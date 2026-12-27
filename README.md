# !0fastload

`!0fastload` — нативный **ASI**-плагин для **GTA San Andreas 1.0 US**, который применяет fastload-патчи при старте процесса.

Плагин рассчитан на использование:

- в одиночной игре;
- при запуске **SA-MP**.

Он **не** зависит от **SAMPFUNCS** и **не** патчит `samp.dll` напрямую.

## Возможности

- В одиночной игре пропускает заставки до главного меню. В SA:MP ранний переход выполняет штатный клиент.
- Убирает штатную заставку, полосу и загрузочную мелодию первого запуска.
- При запуске Arizona RP пропускает внутриигровую заставку и полосу загрузки. При конфликте с другим модом оставляет штатный экран загрузки. Отдельное окно до появления GTA показывает сам Arizona Games Launcher.
- В SA:MP один раз снимает паузу после первой загрузки, если меню уже закрыто. Для подключения к серверу больше не нужно дважды нажимать `Esc`. После спавна `Esc` по-прежнему открывает и закрывает меню паузы.
- В SA:MP убирает 500-мс паузу и плавное проявление стартовой камеры при совпадении штатных команд `main.scm`. Переход звука сохраняется.
- В Arizona RP пропускает плавное появление камеры, но сохраняет паузу 500 мс для загрузки сцены входа.
- Сворачивание, фокус и оформление окна обрабатывает сама игра во всех режимах.
- В одиночной игре ненадолго скрывает главное меню при запуске.
- В одиночной игре запоминает слот, который игра приняла при загрузке из главного меню или меню паузы. При следующем запуске плагин один раз передаёт этот слот игре для проверки и загрузки. Если маркера нет, он повреждён или игра отклоняет сохранение, открывается обычное меню.
- В одиночной игре убирает выдержку чёрного экрана и плавное проявление после загрузки сохранения при старте и из меню паузы. Переход звука и вступление новой игры работают штатно.
- Маркер `!0fastload_lastslot.bin` хранит один байт с номером слота от `0` до `7`. Плагин атомарно заменяет файл в каталоге сохранений (`userfiles`), путь к которому сообщает игра. Если PortableGTA уже перенаправил этот путь, маркер попадает в его каталог. При установке через Mod Loader маркер также остаётся рядом с сохранениями.

## Совместимость

- игра: **GTA San Andreas 1.0 US**. Плагин проверяет PE и инструкции перед установкой соответствующего набора патчей.
- клиенты **SA:MP** — R1, R2, R3, R3-1, R4, R4-2, R5-1 и DL-R1.
- формат: **ASI**;
- архитектура: **x86 (Win32)**.

## Установка

При публикации релиза GitHub Actions собирает плагин для Win32 в профиле `release` из коммита тега и добавляет в **Assets** архив `0fastload.zip` с подписью `!0fastload.asi`.

1. Скачайте `0fastload.zip` из **Assets** и извлеките `!0fastload.asi`. [Релизы](https://github.com/dmitriyewich/-0fastload/releases)
2. Положите `!0fastload.asi` рядом с `gta_sa.exe` или в папку, которую сканирует ASI-loader.
3. При обновлении с [v1.4](https://github.com/dmitriyewich/-0fastload/releases/tag/v1.4) уберите старый `0fastload.asi` из папок, которые сканирует ASI-loader.

Также можно собрать `build\Release\!0fastload.asi` из исходников или скачать и распаковать `fastload-release-win32` из **Artifacts** нужной сборки. [Сборки в GitHub Actions](https://github.com/dmitriyewich/-0fastload/actions/workflows/build-release-win32.yml)

## Сборка

Плагин написан на Rust 2024. Готовый ASI не требует установки Rust и библиотек Visual C++.

### Через Cargo без MSBuild

Установите Rust stable MSVC с Cargo, компоненты MSVC для x86 и Windows SDK из Visual Studio или Build Tools. Проверено с Rust 1.100.1, v145 и Windows SDK 10.0.26100.0.

В PowerShell из корня проекта один раз добавьте 32-битную цель и соберите плагин.

```powershell
rustup target add i686-pc-windows-msvc
.\build.ps1
```

Скрипт запускает Cargo и сохраняет `build\Release\!0fastload.asi`. Команда `.\build.ps1 Debug` создаёт `build\Debug\!0fastload.asi` и `build\Debug\fastload.pdb`.

Без скрипта можно выполнить `cargo build --locked --release`. Полученный `build\cargo\i686-pc-windows-msvc\release\fastload.dll` переименуйте в `!0fastload.asi` при установке.

Release использует `no_std`, LTO, оптимизацию размера и точку входа `DllMain@12`. Встроенного манифеста нет. Плагин импортирует только `KERNEL32.dll`.

### Проверки

Для проверки форматирования и кода понадобятся компоненты `rustfmt` и `clippy`. Если они отсутствуют, выполните `rustup component add rustfmt clippy`.

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

### Через Visual Studio 2026 или MSBuild

Для сборки через MSBuild нужны Rust с целью `i686-pc-windows-msvc`, набор инструментов MSVC `v145` и Windows SDK `10.0.26100.0`. Проект использует платформу `Win32`, решение — `x86`. Оба вызывают `build.ps1`. Для Visual Studio Community укажите путь к MSBuild и выполните одну из двух команд.

```powershell
$msbuild = 'C:\Program Files\Microsoft Visual Studio\18\Community\MSBuild\Current\Bin\MSBuild.exe'
& $msbuild '.\!0fastload.vcxproj' /t:Build /p:Configuration=Release /p:Platform=Win32
& $msbuild '.\!0fastload.sln' /t:Build /p:Configuration=Release /p:Platform=x86
```

## Структура репозитория

| Путь | Назначение |
|------|------------|
| `source/lib.rs`, `source/runtime.rs` | точка входа и поддержка сборки без CRT |
| `source/win.rs`, `source/game.rs` | WinAPI, проверка образа GTA и доступ к игровым данным |
| `source/patch.rs` | проверка инструкций, установка и откат группы патчей |
| `source/launch.rs`, `source/startup.rs` | аргументы запуска, PortableGTA, заставки и музыка |
| `source/fade.rs` | переходы камеры в SA:MP и после загрузки сохранения |
| `source/sp.rs`, `source/slot.rs` | меню одиночной игры, автозагрузка и маркер слота |
| `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml`, `build.rs` | цель x86, профили Cargo и параметры линковки |
| `build.ps1` | сборка через Cargo и подготовка ASI |
| `!0fastload.vcxproj`, `!0fastload.sln` | запуск сборки из Visual Studio и MSBuild |
| `.github/workflows/build-release-win32.yml` | проверки, сборка Win32 и упаковка релиза |

## Примечания

- **SA-MP** определяется по флагам `-c`, `-d`, `/c`, `/d` или параметрам `-h`, `-p`, `/h`, `/p` с допустимым значением хоста или порта. Без этих аргументов наличие `samp.dll` проверяется при старте и повторно при загрузке игры.
- Чтобы сбросить автослот, удалите `!0fastload_lastslot.bin` из каталога userfiles. Чтобы сменить слот, загрузите другое сохранение через меню игры.

### Если антивирус ругается

Некоторые антивирусы могут помечать любые **ASI**-моды как подозрительные. Это нормально для таких файлов. Что можно сделать:

- скачивайте `!0fastload.asi` только из [официального репозитория](https://github.com/dmitriyewich/-0fastload) или из **Releases**;
- добавьте папку с игрой или сам файл `!0fastload.asi` в **исключения** антивируса;
- если файл уже удалили или отправили в карантин — восстановите его и разрешите использование.

Исходники и релизы: [https://github.com/dmitriyewich/-0fastload](https://github.com/dmitriyewich/-0fastload).
