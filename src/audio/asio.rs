//! ASIO host detection is independent from driver installation.
//! See https://asio4all.org/help/frequently-asked-questions/ for distribution terms.
use super::{OutputDevice, OutputPath};
use std::sync::mpsc::{self, Receiver};

pub const SITE: &str = "https://asio4all.org/";
const BUILT: bool = cfg!(all(windows, feature = "asio"));

#[derive(Debug, Clone, PartialEq)]
pub struct Driver {
    pub name: String,
    pub description: String,
    pub visible: bool,
    pub only_32: bool,
}
impl Driver {
    fn asio4all(&self) -> bool {
        [&self.name, &self.description]
            .iter()
            .any(|s| s.to_ascii_lowercase().contains("asio4all"))
    }
    pub fn label(&self) -> String {
        if self.visible {
            format!("ASIO · {}", self.name)
        } else if self.only_32 {
            format!("{} — только 32 бита, недоступен", self.name)
        } else {
            format!("{} — зарегистрирован, но не виден хосту", self.name)
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Host {
    Unsupported,
    NoDriver,
    Ready(Vec<Driver>),
    Installing,
    Error(String),
}
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Installed,
    Cancelled,
    Failed(String),
}

impl Host {
    pub fn scan(devices: &[OutputDevice]) -> Self {
        Self::detect(BUILT, devices, platform::registered)
    }
    fn detect(
        built: bool,
        devices: &[OutputDevice],
        read: impl FnOnce() -> Result<Vec<Driver>, String>,
    ) -> Self {
        if !built {
            return Self::Unsupported;
        }
        let mut drivers = match read() {
            Ok(d) => d,
            Err(e) => return Self::Error(e),
        };
        for d in devices.iter().filter(|d| d.path == OutputPath::Asio) {
            if let Some(found) = drivers.iter_mut().find(|r| {
                !r.only_32
                    && (r.name.eq_ignore_ascii_case(&d.raw_name)
                        || r.description.eq_ignore_ascii_case(&d.raw_name))
            }) {
                found.visible = true;
                found.name.clone_from(&d.raw_name);
            } else {
                drivers.push(Driver {
                    name: d.raw_name.clone(),
                    description: String::new(),
                    visible: true,
                    only_32: false,
                });
            }
        }
        if drivers.is_empty() {
            Self::NoDriver
        } else {
            Self::Ready(drivers)
        }
    }
    pub fn status(&self) -> &str {
        match self {
            Self::Unsupported => crate::i18n::t("asio.unsupported"),
            Self::NoDriver => crate::i18n::t("asio.none"),
            Self::Ready(d) if d.iter().any(|d| d.visible) => crate::i18n::t("asio.choose"),
            Self::Ready(_) => crate::i18n::t("asio.empty"),
            Self::Installing => crate::i18n::t("asio.installing"),
            Self::Error(e) => e,
        }
    }
    pub fn can_install(&self) -> bool {
        match self {
            Self::NoDriver => true,
            Self::Ready(d) => !d.iter().any(Driver::asio4all),
            _ => false,
        }
    }
    pub fn installed_visible(&self) -> bool {
        matches!(self, Self::Ready(ds) if ds.iter().any(|d| d.visible && d.asio4all()))
    }
    fn begin(
        &mut self,
        install: impl FnOnce() -> Outcome + Send + 'static,
    ) -> Option<Receiver<Outcome>> {
        if !self.can_install() {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        *self = Self::Installing;
        std::thread::spawn(move || {
            let _ = tx.send(install());
        });
        Some(rx)
    }
    pub fn install(&mut self) -> Option<Receiver<Outcome>> {
        if !BUILT {
            return None;
        }
        self.begin(platform::install)
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    pub fn registered() -> Result<Vec<Driver>, String> {
        Ok(vec![])
    }
    pub fn install() -> Outcome {
        Outcome::Failed("ASIO доступен только в Windows".into())
    }
}

#[cfg(windows)]
pub(crate) fn setup_driver() -> i32 {
    install_if_missing(BUILT, platform::registered, || {
        platform::run_installer(true)
    })
}

#[cfg(any(windows, test))]
fn install_if_missing(
    built: bool,
    mut scan: impl FnMut() -> Result<Vec<Driver>, String>,
    install: impl FnOnce() -> Outcome,
) -> i32 {
    if !built {
        return 1;
    }
    match scan() {
        Ok(drivers) if drivers.iter().any(|d| !d.only_32) => return 0,
        Err(_) => return 1,
        _ => {}
    }
    match install() {
        Outcome::Installed => match scan() {
            Ok(drivers) if drivers.iter().any(|d| !d.only_32 && d.asio4all()) => 0,
            _ => 1,
        },
        Outcome::Cancelled => 1223,
        Outcome::Failed(_) => 1,
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{os::windows::process::CommandExt, process::Command};
    use windows::{
        core::{w, PCWSTR, PWSTR},
        Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS},
            System::Registry::*,
        },
    };

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: Key exclusively owns one successful RegOpenKeyExW result.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
    fn value(key: &Key, sub: PCWSTR, field: PCWSTR) -> String {
        let mut buf = [0u16; 1024];
        let mut bytes = std::mem::size_of_val(&buf) as u32;
        // SAFETY: sub and field are live terminated UTF-16 names from registered();
        // the byte capacity matches the writable array, and key stays open.
        let rc = unsafe {
            RegGetValueW(
                key.0,
                sub,
                field,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if rc != ERROR_SUCCESS {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..bytes as usize / 2])
            .trim_end_matches('\0')
            .to_owned()
    }
    pub fn registered() -> Result<Vec<Driver>, String> {
        let mut out: Vec<Driver> = vec![];
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
                let mut handle = HKEY::default();
                // SAFETY: predefined hive and static UTF-16 path, writable output handle.
                let rc = unsafe {
                    RegOpenKeyExW(
                        hive,
                        w!("SOFTWARE\\ASIO"),
                        None,
                        KEY_READ | view,
                        &mut handle,
                    )
                };
                if rc == ERROR_FILE_NOT_FOUND {
                    continue;
                }
                if rc != ERROR_SUCCESS {
                    return Err(format!("Ошибка чтения реестра ASIO ({})", rc.0));
                }
                let key = Key(handle);
                for i in 0..u32::MAX {
                    let mut buf = [0u16; 256];
                    let mut len = buf.len() as u32;
                    // SAFETY: len is the UTF-16 buffer capacity including the terminator.
                    let rc = unsafe {
                        RegEnumKeyExW(
                            key.0,
                            i,
                            Some(PWSTR(buf.as_mut_ptr())),
                            &mut len,
                            None,
                            None,
                            None,
                            None,
                        )
                    };
                    if rc == ERROR_NO_MORE_ITEMS {
                        break;
                    }
                    if rc != ERROR_SUCCESS {
                        return Err(format!("Ошибка перечисления ASIO ({})", rc.0));
                    }
                    let name = String::from_utf16_lossy(&buf[..len as usize]);
                    let sub = PCWSTR(buf.as_ptr());
                    if value(&key, sub, w!("CLSID")).is_empty()
                        || out.iter().any(|d| d.name.eq_ignore_ascii_case(&name))
                    {
                        continue;
                    }
                    out.push(Driver {
                        name,
                        description: value(&key, sub, w!("Description")),
                        visible: false,
                        only_32: view == KEY_WOW64_32KEY,
                    });
                }
            }
        }
        Ok(out)
    }
    pub fn install() -> Outcome {
        run_installer(false)
    }
    pub(super) fn run_installer(direct: bool) -> Outcome {
        let Some(root) = std::env::var_os("SystemRoot") else {
            return Outcome::Failed("SystemRoot недоступен".into());
        };
        let shell =
            std::path::PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let result = Command::new(shell)
            .env("SHOAL_ASIO_DIRECT", if direct { "1" } else { "0" })
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                include_str!("install_asio.ps1"),
            ])
            .creation_flags(0x08000000)
            .status();
        match result {
            Ok(s) if s.success() => Outcome::Installed,
            Ok(s) if s.code() == Some(1223) => Outcome::Cancelled,
            Ok(s) if s.code() == Some(10) => Outcome::Failed(
                "Подпись или SHA-256 не прошли проверку. Установщик не запущен.".into(),
            ),
            _ => Outcome::Failed(
                "Не удалось установить ASIO4ALL. Откройте официальный сайт или выберите WASAPI."
                    .into(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn installer_parses_without_execution() {
        let shell = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let status = std::process::Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference='Stop'; [void][scriptblock]::Create($env:SHOAL_TEST_SCRIPT)"])
            .env("SHOAL_TEST_SCRIPT", include_str!("install_asio.ps1"))
            .status().unwrap();
        assert!(status.success());
    }

    #[test]
    fn setup_respects_driver_presence_and_build() {
        let never = || panic!("unexpected driver download");
        assert_eq!(install_if_missing(false, || panic!(), never), 1);
        assert_eq!(
            install_if_missing(true, || Err("registry".into()), never),
            1
        );
        let mut driver = Driver {
            name: "Vendor".into(),
            description: String::new(),
            visible: false,
            only_32: false,
        };
        assert_eq!(
            install_if_missing(true, || Ok(vec![driver.clone()]), never),
            0
        );
        driver.only_32 = true;
        assert_eq!(
            install_if_missing(true, || Ok(vec![driver.clone()]), || Outcome::Cancelled),
            1223
        );
    }

    #[test]
    fn setup_checks_registration_after_install() {
        let empty = || Ok(vec![]);
        assert_eq!(
            install_if_missing(true, empty, || Outcome::Failed("signature".into())),
            1
        );
        assert_eq!(install_if_missing(true, empty, || Outcome::Installed), 1);
        let mut before = true;
        assert_eq!(
            install_if_missing(
                true,
                || {
                    if std::mem::take(&mut before) {
                        return Ok(vec![]);
                    }
                    Ok(vec![Driver {
                        name: "ASIO4ALL v2".into(),
                        description: String::new(),
                        visible: false,
                        only_32: false,
                    }])
                },
                || Outcome::Installed
            ),
            0
        );
    }

    fn device() -> OutputDevice {
        OutputDevice {
            raw_name: "ASIO4ALL v2".into(),
            display_name: "ASIO · ASIO4ALL v2".into(),
            host_id: "asio".into(),
            interface_id: "id".into(),
            path: OutputPath::Asio,
            is_default: false,
        }
    }
    #[test]
    fn unsupported_skips_registry_and_installer() {
        let mut host = Host::detect(false, &[], || panic!());
        assert_eq!(host, Host::Unsupported);
        assert!(host.status().contains("--features asio"));
        assert!(!host.can_install());
        assert!(host.begin(|| panic!()).is_none());
    }
    #[test]
    fn registered_only_is_not_a_playable_output() {
        let scan = || {
            Host::detect(true, &[], || {
                Ok(vec![Driver {
                    name: "Driver".into(),
                    description: "asio4ALL".into(),
                    visible: false,
                    only_32: true,
                }])
            })
        };
        let h = scan();
        assert_eq!(h, scan());
        assert!(!h.installed_visible());
        assert!(!h.can_install());
        let Host::Ready(ds) = h else { panic!() };
        assert!(ds[0].label().contains("32"));
    }
    #[test]
    fn visible_driver_merges_registry_and_host() {
        let h = Host::detect(true, &[device()], || {
            Ok(vec![Driver {
                name: "ASIO4ALL v2".into(),
                description: "Universal".into(),
                visible: false,
                only_32: false,
            }])
        });
        assert!(h.installed_visible());
        let Host::Ready(ds) = h else { panic!() };
        assert_eq!(ds.len(), 1);
        assert_eq!(ds[0].description, "Universal");
    }
    #[test]
    fn completion_requires_rescan_and_blocks_duplicate_launch() {
        for outcome in [
            Outcome::Installed,
            Outcome::Cancelled,
            Outcome::Failed("offline".into()),
        ] {
            let mut h = Host::detect(true, &[], || Ok(vec![]));
            assert_eq!(h, Host::NoDriver);
            let expected = outcome == Outcome::Installed;
            let rx = h.begin(move || outcome).unwrap();
            assert_eq!(h, Host::Installing);
            assert!(h.begin(|| panic!()).is_none());
            let devices = if rx.recv().unwrap() == Outcome::Installed {
                vec![device()]
            } else {
                vec![]
            };
            h = Host::detect(true, &devices, || Ok(vec![]));
            assert_eq!(h.installed_visible(), expected);
            assert_eq!(h.can_install(), !expected);
        }
    }
}
