# Shoal · Техническое руководство

Лёгкий hi-fi аудиоплеер для Windows, Linux и macOS на Rust + egui/eframe.

## Что умеет

- **Настройки:** сохраняются в `<Документы>/Shoal/settings.json` рядом с `library.json`/`session.json` (атомарно, с `.bak`), поэтому подхватываются после переустановки; `session.json` хранит только окно, очередь и позицию. Данные из прежнего каталога `<Документы>/PlayCraft` переносятся автоматически.
- **Библиотека:** импорт файлов и папок перетаскиванием или по пути, поиск, фильтры качества, избранное, удаление треков, обложки и теги.
- **Плейлисты в папках:** CUE-листы разворачиваются в отдельные треки с сегментами одного аудиофайла, а M3U/M3U8, PLS, XSPF, WPL и ASX добавляют ссылки как отдельные треки библиотеки; в просмотре папки с плейлистом показываются треки вместо исходного файла.
- **Плейлисты:** обычные подборки и умные подборки по метаданным (исполнитель, жанр), которые пересобираются вместе с медиатекой.
- **Папки:** отдельный раздел, группировка по реальным каталогам и проигрывание по именам файлов. После последнего трека папки плеер автоматически переходит к следующей папке. Порядок не зависит от тегов, поэтому кириллица, японский и китайский текст в метаданных не ломают очередь. Для CJK-текста подключается системный шрифт.
- **AIFF / AIFF-C:** собственный streaming-парсер (`src/audio/formats/aiff.rs`): AIFF PCM big-endian 8–32 бит, AIFF-C `NONE`/`twos`/`sowt` (little-endian), `in24`/`in32`/`23ni`/`42ni`, `fl32`/`fl64`, 80-bit extended sample rate, `SSND.offset`/padding, seek; integer PCM отдаёт точный left-justified i32 для bypass, float64 без f32-потери, многоканальные 5.1/7.1 сводятся по BS.775; сжатые IMA4/A-law/μ-law помечаются lossy.
- **ALAC (M4A/MP4/CAF):** кодек определяется по контейнеру, а не по расширению (`src/audio/formats/alac.rs`): ALAC в `.m4a/.mp4/.m4b/.caf` отображается как lossless ALAC (AAC в M4A остаётся lossy); 16/20/24/32 бит, mono/stereo exact left-justified i32 для bit-exact bypass, 5.1/7.1 сводятся по BS.775; gapless-обрезка по `iTunSMPB`, MP4 `elst` и CAF `pakt` (priming/remainder/valid frames), файлы без метаданных не обрезаются; sample-accurate seek.
- **FLAC:** собственный pure-Rust декодер (RFC 9639, `src/audio/formats/flac.rs`): 4–32 бит, 1–8 каналов, частоты до 1 048 575 Гц (включая 352,8/384/768 кГц), независимые/L-S/R-S/M-S стерео-режимы с 33-битным side-каналом, fixed/LPC-предикторы, Rice/Rice2/escape, variable block size, seek по SEEKTABLE/покадрово; точный i32 master-путь, CRC8/CRC16 и инкрементальный MD5 с предупреждением при несовпадении; MQA-файлы играются как обычный FLAC и помечаются «FLAC · MQA (без unfold)».
- **WAV / RF64 / BW64 / BWF / Wave64:** собственный streaming-парсер (`src/audio/formats/wav.rs`): PCM 8/16/24/32 бит, `WAVE_FORMAT_EXTENSIBLE` (valid bits и channel mask, включая 24-in-32), IEEE float 32/64, RF64/BW64 `ds64` (>4 ГБ), BWF `bext`, Wave64; integer PCM отдаёт точный left-justified i32 для bit-exact bypass, многоканальные 5.1/7.1 сводятся по BS.775; сжатые ADPCM/μ-law/A-law индексируются как lossy.
- **WavPack (`.wv`):** собственный декодер на Rust (BSD-3, `src/audio/formats/wavpack/`): lossless PCM 8/16/20/24/32-бит (моно/стерео/многоканальный, channel mask 4.0/5.0/5.1/7.1 и BS.775 downmix), exact left-justified i32 для bypass, float, hybrid lossy и **hybrid lossless с sidecar `.wvc`** (shaping weights, cross decorrelation, WVX для 32-bit/float), sample-accurate seek, проверка CRC/блок-чексуммы и встроенного MD5 (Verified/Mismatch/NotVerified, включая ALT-MD5 для big-endian/qmode); hybrid без валидного `.wvc` честно помечается lossy. WavPack DSD (mode 0/1/3, DSD64–DSD512) идёт через общий DSD-конвейер (DoP или FIR 16×/8×). Уведомления — в `THIRD_PARTY_NOTICES.md`.
- **DSD:** DSF, DFF и WavPack DSD (несжатый DSF/DFF и WavPack) читаются как поток. По умолчанию включён **DoP** (DSD over PCM, маркеры `0x05/0xFA`, 24 бит, частота DSD/16): DSD64 → 176,4 кГц, DSD128 → 352,8 кГц и т. д. Громкость и эквалайзер в DoP обходятся (регулируйте на ЦАП). Если ЦАП не поддерживает DoP, плеер автоматически декодирует DSD в PCM с FIR-фильтром (176,4 кГц для DSD64). DFF со сжатием DST не поддерживается.
- **Вывод звука.** На Linux доступны прямой ALSA `hw:` и плагины ALSA. На Windows доступны WASAPI shared и WASAPI exclusive, а сборка с функцией `asio` добавляет прямой ASIO. CoreAudio hog пока не реализован.
- **Выбор устройства.** Shoal запоминает путь и идентификатор интерфейса. При отсутствии ID используется имя. Старый ключ из хоста и имени обновляется при успешном сопоставлении. Наведите курсор на устройство, чтобы увидеть имя и ID.
- **Сканер интерфейсов и диагностика.** Во вкладке «Аудио → Вывод» список устройств показан слева, а справа — карточка возможностей выбранного интерфейса. Кнопка «Сканировать» запускает фоновый probe без остановки воспроизведения: драйвер/шина, PCM (битность/частота/float), Native DSD и DoP раздельно, путь (прямой hardware / exclusive / ASIO / микшер), точность проверки и предупреждения (занято, exclusive запрещён, SPECIAL без quirk). На Linux используются ALSA `hw:`/`pcm_info`, `/proc/asound/card*/streamN` и `/sys/class/sound`; входы (USB-микрофон, line-in) в список вывода не попадают. Для PipeWire/PulseAudio/ALSA default показывается «через микшер (caps скрыты)». На Windows бэкенд читает WASAPI render endpoints через `MMDeviceEnumerator`/property store, проверяет exclusive-форматы `IsFormatSupported` (shared помечается как микшер, DoP — только кандидат для exclusive, native DSD из WASAPI не заявляется); ASIO-устройства показываются отдельно только при сборке `--features asio`. На macOS CoreAudio HAL читает физические форматы output-потоков (`AudioStreamRangedDescription`), native DSD не заявляет, DoP — отдельно. Windows/macOS-код компиляционно проверен под соответствующие таргеты; рантайм-проверка на этих ОС остаётся за владельцем. Команда `shoal --audio-diag` печатает те же отчёты сканера. Для DoP нужны прямой путь, подходящий 24-битный формат и совместимый ЦАП; диагностика проверяет формат/частоту, но не подтверждает декодирование DoP самим ЦАПом.
- **Аудиотракт и DSP-студия (вкладки):** «Вывод» (двухколоночный список устройств + сканер возможностей, буфер чтения 50–500 МБ, Output Format, частота/разрядность/ресемплер 384/512 тапов, TPDF dither только при понижении, DSD/DoP), «Эквалайзер» (15-полосный графический EQ + параметрический PEQ на общем движке с суперпозицией, preamp/auto-headroom), «Громкость» (дБ-шкала, Volume Protection, clip protection, Loudness и EBU R128 Volume Leveling по трекам/альбомам с фоновым анализом), «Обработка» (DSP-цепочка и причины обхода, пиковый метр L/R, clip-индикатор, баланс/Mono/полярность, crossfeed для наушников), «Комната» (задел под Convolution/Room Correction), «Экспериментальные MP3» (только MP3: De-Harsh, Harmonic Air/2× oversampling, общий dry/wet, look-ahead лимитер, авто-оценка среза по битрейту и ручной срез 8–20 кГц; гейт >160 кбит/с в авто-режиме, по умолчанию выключено, не bit-perfect). Целочисленные PCM-источники (WAV/RF64/BWF/Wave64, AIFF/AIFF-C, WavPack, FLAC, ALAC через Symphonia) поддерживают точный bit-exact bypass на целочисленном выводе; многоканальные 5.1/7.1 сводятся в стерео по ITU-R BS.775 (LFE игнорируется).

## Сборка

Установите Rust через rustup. В CI используется Rust 1.100.1, указанный в [файле версии](.github/rust-toolchain.toml). Для локального повторения можно выполнить `rustup toolchain install 1.100.1 --profile minimal` и `cargo +1.100.1 test --locked`. Обычный запуск Cargo использует ваш локальный компилятор.

### Linux

```bash
sudo apt install build-essential pkg-config libasound2-dev libx11-dev libxkbcommon-dev \
  libwayland-dev libgl1-mesa-dev
cargo build --release --locked
./target/release/shoal
```

Для запуска готового бинарника нужны ALSA (`libasound2` или `libasound2t64` в зависимости от дистрибутива), X11 или Wayland с xkbcommon и драйвер OpenGL. Для вывода через PipeWire или PulseAudio может понадобиться `pipewire-alsa` или `libasound2-plugins`.

Для японских/китайских/корейских тегов желательно установить шрифт Noto CJK (например, `fonts-noto-cjk`); Shoal также ищет `NotoSansCJK-Regular.ttc`, `wqy-*` и `DroidSansFallback`.

#### Упаковка Linux x86-64

Из корня проекта соберите `cargo build --release --locked`. Скрипты используют `target/release/shoal` или путь к бинарнику первым аргументом. Готовые пакеты находятся в `target/packages/`. Собирайте бинарник в целевом дистрибутиве или на совместимой версии glibc. AppImage также использует системную glibc.

| Формат | Команда | Требования |
|---|---|---|
| Debian / Ubuntu | `packaging/linux/build-deb.sh` | dpkg-dev, dpkg-deb |
| RPM | `packaging/linux/build-rpm.sh` | rpmbuild, автоматический анализ зависимостей ELF |
| Arch Linux | `packaging/arch/build-arch.sh` | makepkg, Rust, pkgconf и зависимости PKGBUILD. Собирать обычным пользователем |
| AppImage | `packaging/linux/build-appimage.sh` | curl, проверенные appimagetool и runtime. Для локальных копий задайте APPIMAGETOOL и APPIMAGE_RUNTIME |
| Flatpak | `packaging/flathub/build.sh` | flatpak-builder, Freedesktop Platform, SDK и расширение rust-stable ветки 25.08 в пользовательской установке |

Arch собирается из локального архива исходников, для которого скрипт вычисляет SHA-256. Для запуска AppImage дайте файлу право исполнения. При отсутствии FUSE используйте параметр `--appimage-extract-and-run`. AppImage использует системную ALSA. Нативным сборкам нужны доступ к звуковому устройству через права сеанса и совместимые системные библиотеки. Запуск от root не требуется.

Перед сборкой Flatpak выполните `cargo fetch --locked --target x86_64-unknown-linux-gnu`. При обновлении зависимостей запустите `FLATPAK_CARGO_GENERATOR=/путь/flatpak-cargo-generator.py packaging/flathub/prepare.sh` с установленными Python-зависимостями генератора. Скрипт создаёт отдельную копию проекта без зависимости от ASIO SDK. Flatpak Builder скачивает архивы по контрольным суммам до изолированной сборки Cargo.

Для теста на Steam Deck установите локальный пакет в Desktop Mode командой `flatpak install --user ./target/packages/Shoal-*-x86_64.flatpak`. Запуск — `flatpak run app.shoal.Shoal`. Для Game Mode добавьте приложение в Steam как стороннюю игру. Музыка доступна только для чтения, запись разрешена в «Документы/Shoal». Другие папки, включая microSD, выбирайте через системный диалог. Звук идёт через PulseAudio или PipeWire. Для прямого ALSA и DoP используйте нативную сборку. На Steam Deck эти сценарии ещё требуют проверки.

### Windows

Используйте Rust x64 MSVC, Visual Studio Build Tools с компонентами C++ и Windows SDK. Для запуска на другом компьютере может понадобиться Microsoft Visual C++ Redistributable x64.

```powershell
cargo build --release --locked
.\target\release\shoal.exe
```

#### WASAPI Exclusive

В «Звук → Вывод» для каждого Windows-устройства со стабильным идентификатором есть два режима. Shared использует системный микшер. Exclusive открывает стереовыход монопольно и удерживает его в том числе на паузе. Чтобы освободить устройство, переключитесь на shared.

При выборе частоты источника Shoal запрашивает её без округления. Для автоматической битности в приоритете целочисленные форматы 32 и 24 бита. Для DoP требуется совместимый ЦАП. Если эксклюзивный режим занят или запрещён, Shoal пробует общий режим того же выхода и показывает причину. При потере активного устройства воспроизведение останавливается.

Для ручной проверки на Windows закройте другие приложения, использующие ЦАП, уменьшите громкость и запустите `cargo test --locked wasapi_exclusive_output_smoke -- --ignored --nocapture`. Будет воспроизведён короткий тестовый сигнал. Чтобы указать устройство, задайте `SHOAL_TEST_ENDPOINT` из `shoal --audio-diag`.

#### ASIO (Windows, необязательно)

Функция `asio` добавляет в исполняемый файл ASIO-хост. Для сборки нужны LLVM/Clang с `libclang.dll` и Steinberg ASIO SDK. Укажите корень SDK с каталогами `common` и `host/pc`. Если путь не задан, `asio-sys` может попытаться скачать SDK.

```powershell
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
$env:CPAL_ASIO_DIR = "C:\SDK\ASIO"
cargo build --release --locked --features asio
```

Драйвер ЦАПа устанавливается в Windows отдельно. После установки совместимого драйвера в сборке с ASIO появятся устройства «ASIO · …». Обычная сборка поддерживает WASAPI без ASIO.

В разделе «Звук → Вывод → Драйверы ASIO» Shoal сопоставляет записи реестра с доступными выходами. Драйверы, зарегистрированные только для 32-битных приложений, отмечаются отдельно. После ручной установки нажмите «Проверить снова» и выберите выход. Команда `shoal --audio-diag` также показывает состояние хоста и список драйверов.

Если драйвера производителя нет, можно выбрать «Установить ASIO4ALL». Только после подтверждения Shoal запускает интерактивную установку через WinGet. Если WinGet отсутствует, Shoal скачивает установщик 2.16 с официального сайта, проверяет SHA-256 из [манифеста WinGet](https://github.com/microsoft/winget-pkgs/blob/master/manifests/m/MichaelTippach/ASIO4ALL/2.16/MichaelTippach.ASIO4ALL.installer.yaml) и подпись Authenticode до запроса UAC. При ошибке проверки установка прекращается. Выбранное устройство не меняется автоматически. Драйвер не входит в поставку Shoal. [Сайт ASIO4ALL](https://asio4all.org/) · [FAQ и условия распространения](https://asio4all.org/help/frequently-asked-questions/).

#### Установщик Windows x64

Откройте Developer PowerShell для Visual Studio x64 с `dumpbin.exe` и установите Inno Setup 6.3 или новее с русской локализацией. Скрипт ищет `ISCC.exe` в PATH и стандартном каталоге Inno Setup 6. Из корня проекта выполните одну команду.

```powershell
.\packaging\windows\build.ps1 -SkipAsio
.\packaging\windows\build.ps1 -Asio
```

По умолчанию используется WASAPI. Для `-Asio` нужны переменные из раздела выше. В `target/packages/Shoal-<версия>-windows-x64-<вариант>-<подпись>/` появятся копия `shoal.exe`, установщик, `dependencies.txt` и `SHA256SUMS`. Для проверки скачанного файла сравните результат `Get-FileHash -Algorithm SHA256 <файл>` с соответствующей строкой.

Установка выполняется для текущего пользователя в `%LOCALAPPDATA%\Programs\Shoal`. Ярлык в меню «Пуск» создаётся автоматически, на рабочем столе — по выбору. Удаление через настройки Windows сохраняет медиатеку, настройки и системные драйверы. Драйверы, SDK и VC Redist в комплект не входят. Если в отчёте `dumpbin` указаны VCRUNTIME или MSVCP, для запуска требуется Microsoft Visual C++ Redistributable x64. Сборка использует стандартную конфигурацию CRT для Rust MSVC.

**Подписание.** Только в защищённой среде с Windows SDK и сертификатом подписи кода в хранилище текущего пользователя `CurrentUser\My` задайте `SHOAL_CERT_THUMBPRINT` (40 шестнадцатеричных символов) и `SHOAL_TIMESTAMP_URL` (служба RFC 3161). Добавьте `-Sign` к команде. SignTool подписывает копию программы до упаковки, затем установщик, и проверяет обе подписи. Для подписей и меток времени применяется SHA-256. Не сохраняйте закрытые ключи в проекте. [Microsoft SmartScreen](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation) может показывать предупреждение для нового файла, включая файлы с EV-подписью.

### macOS

Установите Xcode Command Line Tools (`xcode-select --install`). Для текущего процессора выполните `cargo build --release --locked`. Для двух отдельных бинарников Apple Silicon и Intel выполните команды на Mac.

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release --locked --target aarch64-apple-darwin
cargo build --release --locked --target x86_64-apple-darwin
```

Бинарники находятся в `target/<архитектура>-apple-darwin/release/shoal`. Вывод через CoreAudio shared проходит через системный микшер.

#### Универсальный DMG

Установите обе цели Rust, затем запустите `packaging/macos/build-dmg.sh` на Mac. Скрипт соберёт приложение для macOS 12 и новее, проверит обе архитектуры и создаст DMG с локальной подписью ad hoc в `target/packages/`. Такая подпись подходит для тестов и не удостоверяет издателя. Плеер использует CoreAudio, доступ к микрофону не требуется. DoP через общий микшер недоступен.

Для выпуска в защищённой среде задайте `SHOAL_DEVELOPER_ID` (Developer ID Application) и `SHOAL_NOTARY_PROFILE` (имя профиля notarytool в связке ключей), затем выполните `packaging/macos/build-dmg.sh --release`. Скрипт подпишет и отправит на проверку Apple сначала приложение, затем образ диска. Секреты в репозиторий не добавляйте.

### GitHub Actions

[CI](.github/workflows/ci.yml) запускает тесты на Linux, Windows MSVC и macOS при push, pull request и ручном запуске. Для macOS тесты выполняются на архитектуре раннера один раз, сборка проверяется для обеих архитектур.

При успешной упаковке задание Windows сохраняет неподписанный установщик WASAPI и отчёты в артефактах запуска на семь дней.

Дополнительная проверка ASIO запускается вручную с параметром `asio`. В окружении GitHub `asio` задайте секрет `ASIO_SDK_URL` с HTTPS-ссылкой на разрешённый ZIP и переменную `ASIO_SDK_SHA256` с ожидаемым SHA-256. Задание проверяет архив до распаковки. Драйверы не устанавливаются, SDK и результаты ASIO-сборки не публикуются.

## Проверка

```bash
cargo test
cargo run -- --screenshot /tmp/shoal.png
```

Проверка на реальной медиатеке (папка или отдельный файл):

```bash
SHOAL_TEST_MEDIA="$HOME/Музыка" cargo test real_media_library_scan_decode_and_play_smoke -- --ignored --nocapture
```

Полезные переменные для снимков интерфейса: `SHOAL_VIEW=folders|playlists|audio|...`, `SHOAL_DETAIL=1`, `SHOAL_NATIVE=1`, `SHOAL_MODAL=1`. Старые имена `PLAYCRAFT_*` поддерживаются как запасные.

### Диагностика прерываний PCM и DSD → PCM

Для одного прогона в Linux запустите Shoal из терминала с новым файлом журнала.

```bash
SHOAL_PCM_TRACE=1 shoal 2>"shoal-pcm-$(date +%s).log"
```

Включите один трек, отметьте время слышимых пауз и закройте плеер после теста. Для сравнения повторите с тем же устройством, частотой и громкостью. В журнале выбирайте строки с префиксом `shoal-pcm`. Перед отправкой проверьте имя устройства и остальные сообщения stderr.

- `start` содержит параметры потока на момент открытия, включая `mp3`, `mp3_bitrate` и `mp3_cutoff` для экспериментальной обработки MP3. Для DoP эта диагностика отключена. При бесшовном переходе счётчики продолжают отсчёт в том же потоке.
- `sample` фиксирует изменения счётчиков и ожидания хранилища, а также контрольный снимок примерно каждые 10 секунд. `stop` сохраняет показания перед закрытием. Интерфейс опрашивает поток не чаще пяти раз в секунду. Время `unix_ms` относится к наблюдению, несколько событий могут попасть в одну запись.
- Сравнивайте прирост `data_underruns` (не хватило данных), `device_errors` (ошибки вывода) и `lock_misses` (занят замок). `storage_wait` показывает ожидание сетевого источника в момент опроса. Короткое ожидание может пройти между опросами.
- `block_frames` — число кадров последнего измеренного блока. Поля `*_p99_ns` показывают 99-й процентиль времени обработки в наносекундах. `max_render_permille` равный 1000 означает, что максимальное время рендера достигло длительности блока. Нулевые счётчики не исключают прерывания в системном микшере или на устройстве.
