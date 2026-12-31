<p align="center">
  <img src="assets/icons/shoal-256.png" width="136" height="136" alt="Shoal">
</p>
<h1 align="center">Shoal</h1>
<p align="center">
  <strong>Hi-Fi плеер для вашей музыкальной коллекции</strong><br>
  Windows &nbsp; · &nbsp; Linux &nbsp; · &nbsp; macOS
</p>
<p align="center"><strong>Русский</strong> · <a href="README.en.md">English</a></p>
<p align="center">
  <a href="https://github.com/skarpsill/Shoal/releases/tag/v0.6.0-beta.1"><strong>Скачать 0.6.0 Beta 1</strong></a> &nbsp; · &nbsp;
  <a href="https://github.com/skarpsill/Shoal/releases">Все релизы</a> &nbsp; · &nbsp;
  <a href="GUIDE.md">Техническое руководство</a>
</p>

Перетащите папку с музыкой в Shoal и включите первый трек. Плеер пройдёт по файлам в порядке их имён и сам перейдёт к следующей папке. Это удобно для концертных записей и сборников, даже если в них нет тегов.

## Как слушать

- **По альбомам и исполнителям.** Найдите запись по тегам, добавьте треки в избранное или создайте умный плейлист. Когда в коллекции появятся новые треки нужного жанра или исполнителя, Shoal добавит их в подборку.
- **С того же места.** При следующем запуске Shoal восстановит очередь и позицию в треке. Воспроизведение останется на паузе, пока вы не нажмёте ▶.
- **В наушниках или через ЦАП.** Выберите устройство и проверьте, какая обработка активна. Для настройки звука есть 15-полосный и параметрический эквалайзеры, выравнивание громкости по трекам или альбомам и кроссфид для наушников.
- **Без пауз между треками.** Shoal заранее готовит следующий совместимый трек. В настройках вывода можно проверить возможности ЦАП и выбрать режим воспроизведения.

## Скачать и установить

**0.6.0 Beta 1** — предварительная версия для тестирования. Выберите пакет для своей системы.

| Система | Скачать | Что учесть |
|---|---|---|
| Windows x64 | [EXE](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/Shoal-0.6.0-beta.1-windows-x64-wasapi-unsigned.exe) | WASAPI Shared / Exclusive. Установщик без цифровой подписи. |
| macOS 12+ | [DMG](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/Shoal-0.6.0-beta.1-universal-adhoc.dmg) | Apple Silicon и Intel. Подпись ad hoc, без нотариального заверения Apple. |
| Arch Linux | [pkg.tar.zst](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/shoal-0.6.0beta1-1-x86_64.pkg.tar.zst) | Установите через `sudo pacman -U ./shoal-0.6.0beta1-1-x86_64.pkg.tar.zst` |
| Debian / Ubuntu | [DEB](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/shoal_0.6.0-beta.1_amd64.deb) | glibc 2.43+ |
| Fedora | [RPM](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/shoal-0.6.0-beta.1-1.x86_64.rpm) | glibc 2.43+ |
| Linux | [AppImage](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/Shoal-0.6.0-beta.1-x86_64.AppImage) | glibc 2.43+. Разрешите запуск файла в его свойствах. |
| Linux | [Flatpak](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/Shoal-0.6.0-beta.1-x86_64.flatpak) | Freedesktop 25.08. Звук через системный аудиосервер. |

Все пакеты Linux рассчитаны на x86_64. [Контрольные суммы SHA-256](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/SHA256SUMS) доступны для всех семи пакетов.

## Форматы и вывод звука

| Записи | Поддержка |
|---|---|
| Без потерь | FLAC, ALAC, WAV, AIFF, WavPack с файлом коррекции для гибридных записей |
| С потерями | MP3, AAC, Ogg Vorbis |
| DSD | DSF, DFF без сжатия DST, WavPack DSD |

Для передачи DSD через **DoP** нужен совместимый ЦАП и прямой вывод. В этом режиме регулируйте громкость на ЦАП — Shoal обходит программную громкость и эквалайзер. Если DoP недоступен, плеер преобразует DSD в PCM.

## Сборка из исходников

Установите Rust и [зависимости для вашей системы](GUIDE.md#сборка), затем выполните команды из корня проекта.

```sh
cargo build --release --locked
cargo test --locked
```
