# Проверка VOID 0.1.16

## Встроенные метаданные

Хранилище добавляет один блок верхнего уровня uuid с идентификатором 297b96b8-6464-4af0-bfdc-aefa3b4cceaa. В начале блока записан полный размер в 4 байтах в порядке от старшего байта к младшему, тип uuid и 16 байт идентификатора. Оставшаяся часть блока содержит объект JSON в UTF-8 с полями name, date, game, duration и marks. Длительность и метки указаны в секундах. Предел размера JSON составляет 2 000 000 байт.

Для быстрой проверки собственных файлов VOID используйте независимый парсер на Python 3.10 или новее. Он проверяет структуру контейнера и отсутствие соседних JSON.

~~~powershell
python -B .\tests\mp4_metadata.py 'D:\Видео\VOID_Example.mp4'
~~~

Проверки на Windows 11 x64 прошли для 106 тестов Cargo, в том числе тестов с H.264 и AAC. Проверены 64-битные размеры, неизвестные UUID, обрывы, повторный запуск переноса, конфликт старых и встроенных данных, сохранение исходных байтов, времени, меток и кириллицы. Обрезка и восстановление проходят через ту же публикацию MP4. Тесты также проверяют чтение старых пар и отказ менять некорректные данные. Весь проект проверен строгим Clippy, включая тестовые цели.

## Проверки плеера и оверлея

Тест reopen_clips_on_the_same_worker восемь раз открывает ролик на одном рабочем потоке с чередованием закрытия и замены, проверяя получение кадра после каждого открытия. В режиме --check-player приложение проходит два круга через панель и оверлей. На каждом этапе проверяется реакция на отсутствующую дорожку, переход к пятой секунде на паузе, переключение дорожки, громкость и продолжение просмотра. Аудиопроверка получает сигнал только тестового процесса. В каталоге .void-ui-test сохраняются кадры окна, оверлея и звук плеера.

Режим --check-ui проверяет масштаб 70, 83 и 140 %, непрозрачность 35 и 85 %, переключатель размытия, маску окна и возврат из трея. Режим --check-host проверяет переход кнопкой панели, реакцию на команду горячей клавиши и сохранение истории повтора после принудительного завершения тестового процесса интерфейса.

## Повторная проверка

Запускайте команды в PowerShell 7 из каталога исходников после настройки окружения сборки. Скрипты используют тестовую программу fixture.exe, её окно может появляться на экране. Для --check-host нужен новый каталог результатов.

~~~powershell
cargo fmt --all -- --check
.\build.ps1
$env:FFMPEG_DIR = (Resolve-Path .\deps\ffmpeg).Path
$env:PATH = "$env:FFMPEG_DIR\bin;$env:PATH"
.\tests\make-player-sample.ps1 -OutFile .\test-media.mp4
$env:VOID_TEST_MEDIA = (Resolve-Path .\test-media.mp4).Path
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace -- --include-ignored --test-threads=1
.\tests\background.ps1 -Bin .\dist -OutputRoot .\build\check-host
$env:VOIDREPLAY_BENCH_1080 = '1'
$env:VOIDREPLAY_BENCH_SOUND = '1'
$env:VOIDREPLAY_BENCH_STEP_MS = '3'
.\tests\integration.ps1 -Bin .\dist -VideoProfile fast60 -OutputRoot .\build\capture
$env:VOID_TEST_FILTER = '1'
New-Item -ItemType Directory .\build\check-ui, .\build\check-player
Start-Process .\dist\VoidReplay.exe -ArgumentList '--check-ui .\build\check-ui' -Wait
Start-Process .\dist\VoidReplay.exe -ArgumentList '--check-player .\build\check-player .\test-media.mp4' -Wait
~~~

Фоновая проверка пишет журнал в .void-host-test внутри каталога результатов. Проверки интерфейса и плеера используют .void-ui-test. Сквозная проверка создаёт report.json в каталоге integration-*.
