//! One COM apartment per active exclusive render client. Only owned audio
//! state, a stop flag and status messages cross the apartment boundary.
use super::{dop_worker as dop, pcm, wasapi_format::Format, EngineBackend};
use crate::audio::OutputBitDepth;
use cpal::SampleFormat;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::{
    core::{Error, GUID, PCWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Media::Audio::*,
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
            },
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
};

type Status = Result<(SampleFormat, u32), String>;
pub(super) struct Stream {
    pub(super) frames: u32,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    status: mpsc::Receiver<Status>,
}
impl Stream {
    pub(super) fn open(
        id: String,
        rate: u32,
        depth: OutputBitDepth,
        backend: EngineBackend,
        dither: bool,
    ) -> Result<(Self, SampleFormat), String> {
        if id.is_empty() || id.contains('\0') || !(1..=3_072_000).contains(&rate) {
            return Err("Некорректный идентификатор или частота WASAPI".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (tx, status) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("Shoal WASAPI".into())
            .spawn(move || {
                if let Err(e) = run(&id, rate, depth, backend, dither, &stopping, &tx) {
                    let _ = tx.send(Err(e));
                }
            })
            .map_err(|e| e.to_string())?;
        let mut s = Self {
            frames: 0,
            stop,
            worker: Some(worker),
            status,
        };
        let (format, frames) = s
            .status
            .recv()
            .map_err(|_| "Не удалось запустить поток WASAPI")??;
        s.frames = frames;
        Ok((s, format))
    }
    pub(super) fn failure(&self) -> Option<String> {
        match self.status.try_recv() {
            Ok(Err(e)) => Some(e),
            Err(mpsc::TryRecvError::Disconnected) => Some("Поток WASAPI остановлен".into()),
            _ => None,
        }
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: constructed only after successful initialization on this thread.
        unsafe { CoUninitialize() }
    }
}
struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: unique owned handle, dropped after the client and its services.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
struct Playing<'a>(&'a IAudioClient);
impl Drop for Playing<'_> {
    fn drop(&mut self) {
        // SAFETY: the guard borrows the started client on its COM thread.
        unsafe {
            let _ = self.0.Stop();
        }
    }
}
fn message(e: Error) -> String {
    match e.code() {
        AUDCLNT_E_DEVICE_IN_USE => "Устройство занято другим приложением".into(),
        AUDCLNT_E_DEVICE_INVALIDATED => "Аудиоустройство отключено".into(),
        AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => {
            "Монопольный режим запрещён в настройках Windows".into()
        }
        AUDCLNT_E_UNSUPPORTED_FORMAT => "Устройство не поддерживает выбранный формат".into(),
        _ => format!("WASAPI: {e}"),
    }
}

fn wave(rate: u32, format: Format, legacy: bool) -> WAVEFORMATEXTENSIBLE {
    let align = (2 * format.bytes()) as u16;
    let tag = if format == Format::Float { 3 } else { 1 };
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: if legacy { tag } else { 0xfffe },
            nChannels: 2,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * u32::from(align),
            nBlockAlign: align,
            wBitsPerSample: align * 4,
            cbSize: if legacy { 0 } else { 22 },
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: if format == Format::Valid24 {
                24
            } else {
                align * 4
            },
        },
        dwChannelMask: 3,
        SubFormat: GUID::from_values(
            tag.into(),
            0,
            0x0010,
            [0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71],
        ),
    }
}

/// Probe the physical endpoint before constructing the resampler. CPAL's
/// shared-mode rates are not the exclusive capabilities of the DAC.
pub(super) fn pcm_rate(id: &str, desired: u32, depth: OutputBitDepth) -> Result<u32, String> {
    if id.is_empty() || id.contains('\0') {
        return Err("Некорректный идентификатор WASAPI".into());
    }
    let id: Vec<_> = id.encode_utf16().chain([0]).collect();
    thread::Builder::new()
        .name("Shoal WASAPI formats".into())
        .spawn(move || {
            // SAFETY: this thread owns the COM apartment and all interfaces.
            // The ID and each WAVEFORMAT remain valid throughout each probe.
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED)
                    .ok()
                    .map_err(message)?;
                let _apartment = Apartment;
                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(message)?;
                let device = enumerator.GetDevice(PCWSTR(id.as_ptr())).map_err(message)?;
                let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(message)?;
                let rates = [
                    1536000, 1411200, 768000, 705600, 384000, 352800, 192000, 176400, 96000, 88200,
                    64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000,
                ];
                for rate in
                    std::iter::once(desired).chain(rates.into_iter().filter(|&r| r < desired))
                {
                    for &format in Format::candidates(depth, false) {
                        for legacy in [false, true] {
                            if legacy && format == Format::Valid24 {
                                continue;
                            }
                            let spec = wave(rate, format, legacy);
                            let hr = client.IsFormatSupported(
                                AUDCLNT_SHAREMODE_EXCLUSIVE,
                                std::ptr::addr_of!(spec.Format),
                                None,
                            );
                            if hr == AUDCLNT_E_UNSUPPORTED_FORMAT {
                                continue;
                            }
                            hr.ok().map_err(message)?;
                            return Ok(rate);
                        }
                    }
                }
                Err(format!(
                    "WASAPI exclusive: нет совместимого стереоформата до {desired} Гц"
                ))
            }
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "WASAPI: ошибка проверки частоты".to_string())?
}

fn initialize(
    device: &IMMDevice,
    rate: u32,
    depth: OutputBitDepth,
    dop: bool,
) -> Result<(IAudioClient, Format), String> {
    // SAFETY: activation, format probes and initialization stay in this apartment.
    // Each wave structure lives through the synchronous call and cbSize describes
    // only initialized bytes. Exclusive probes take no closest-match pointer.
    unsafe {
        let mut client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(message)?;
        let mut period = 0;
        client
            .GetDevicePeriod(Some(&mut period), None)
            .map_err(message)?;
        for &format in Format::candidates(depth, dop) {
            for legacy in [false, true] {
                if legacy && format == Format::Valid24 {
                    continue;
                }
                let spec = wave(rate, format, legacy);
                let ptr = std::ptr::addr_of!(spec.Format);
                let hr = client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, ptr, None);
                if hr == AUDCLNT_E_UNSUPPORTED_FORMAT {
                    continue;
                }
                hr.ok().map_err(message)?;
                let init = |c: &IAudioClient, period| {
                    c.Initialize(
                        AUDCLNT_SHAREMODE_EXCLUSIVE,
                        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        period,
                        period,
                        ptr,
                        None,
                    )
                };
                match init(&client, period) {
                    Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                        let frames = i64::from(client.GetBufferSize().map_err(message)?);
                        let aligned = (frames * 10_000_000 + i64::from(rate) / 2) / i64::from(rate);
                        drop(client);
                        client = device.Activate(CLSCTX_ALL, None).map_err(message)?;
                        init(&client, aligned).map_err(message)?;
                    }
                    result => result.map_err(message)?,
                }
                return Ok((client, format));
            }
        }
    }
    Err(format!(
        "WASAPI exclusive: нет совместимого стереоформата для {rate} Гц"
    ))
}

fn renderer(
    backend: EngineBackend,
    format: Format,
    count: usize,
    dither: bool,
    rate: u32,
) -> Box<dyn FnMut(&mut [u8])> {
    if let EngineBackend::Pcm(shared) = &backend {
        if format == Format::Float {
            let mut samples = vec![0f32; count];
            let mut render = pcm::renderer::<f32>(shared.clone(), 2, None, false, rate);
            return Box::new(move |bytes| {
                render(&mut samples);
                for (out, value) in bytes.chunks_exact_mut(4).zip(&samples) {
                    out.copy_from_slice(&value.to_le_bytes());
                }
            });
        }
    }
    let mut samples = vec![0i32; count];
    let mut render: Box<dyn FnMut(&mut [i32])> = match backend {
        EngineBackend::Pcm(shared) => {
            let bits = super::format_info(format.sample()).1;
            Box::new(pcm::renderer::<i32>(
                shared,
                2,
                Some(bits.into()),
                dither,
                rate,
            ))
        }
        EngineBackend::Dop(shared) => Box::new(dop::renderer::<i32>(shared)),
        EngineBackend::NativeDsd(_) => Box::new(|samples: &mut [i32]| samples.fill(0)),
    };
    Box::new(move |bytes| {
        render(&mut samples);
        format.pack(&samples, bytes);
    })
}

fn run(
    id: &str,
    rate: u32,
    depth: OutputBitDepth,
    backend: EngineBackend,
    dither: bool,
    stop: &AtomicBool,
    tx: &mpsc::Sender<Status>,
) -> Result<(), String> {
    let id: Vec<_> = id.encode_utf16().chain([0]).collect();
    // SAFETY: this fresh thread owns its COM lifetime. The UTF-16 endpoint ID
    // is NUL-terminated and remains alive until GetDevice returns.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(message)?;
    }
    let _apartment = Apartment;
    // SAFETY: the event is unnamed, auto-reset and owned by Event. All COM
    // interfaces are local and dropped before the apartment guard.
    let (event, device) = unsafe {
        let event = Event(CreateEventW(None, false, false, None).map_err(message)?);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(message)?;
        (
            event,
            enumerator.GetDevice(PCWSTR(id.as_ptr())).map_err(message)?,
        )
    };
    let (client, format) = initialize(
        &device,
        rate,
        depth,
        matches!(backend, EngineBackend::Dop(_)),
    )?;
    // SAFETY: the initialized client outlives the service and borrows a live event.
    let (frames, service) = unsafe {
        client.SetEventHandle(event.0).map_err(message)?;
        let service: IAudioRenderClient = client.GetService().map_err(message)?;
        (client.GetBufferSize().map_err(message)?, service)
    };
    if frames == 0 || frames > rate * 2 {
        return Err("Некорректный буфер WASAPI".into());
    }
    let count = frames as usize * 2;
    let mut render = renderer(backend, format, count, dither, rate);
    let mut bytes = vec![0u8; count * format.bytes()];
    let mut write = || -> Result<(), String> {
        render(&mut bytes);
        // SAFETY: exclusive event mode grants exactly one complete buffer.
        // The stereo byte count follows the negotiated block alignment. The
        // independent scratch buffer cannot overlap the endpoint allocation.
        unsafe {
            let dst = service.GetBuffer(frames).map_err(message)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            service.ReleaseBuffer(frames, 0).map_err(message)
        }
    };
    write()?;
    // SAFETY: event and initial packet are ready. Playing balances Start.
    unsafe {
        client.Start().map_err(message)?;
    }
    let _playing = Playing(&client);
    tx.send(Ok((format.sample(), frames)))
        .map_err(|_| "Запуск отменён")?;
    let mut last = Instant::now();
    while !stop.load(Ordering::Acquire) {
        // SAFETY: no other thread closes this event. Polling bounds stop latency.
        match unsafe { WaitForSingleObject(event.0, 50) } {
            WAIT_OBJECT_0 => {
                write()?;
                last = Instant::now();
            }
            WAIT_TIMEOUT if last.elapsed() < Duration::from_secs(2) => continue,
            WAIT_TIMEOUT => return Err("Устройство WASAPI не отвечает".into()),
            _ => return Err("Ошибка ожидания события WASAPI".into()),
        }
    }
    Ok(())
}
