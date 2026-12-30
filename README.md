# TinyAsrTalkToText

Локальная диктовка и расшифровка аудио для Windows x64 на базе [Telegram TinyASR](https://huggingface.co/TelegramMessenger/TinyASR). Один переносимый EXE: без .NET, FFmpeg, установки кодеков и без отправки аудио в сеть.

## Возможности

- **Голосовой ввод в любое приложение.** Удерживайте `Ctrl + Win`, говорите и отпустите — очищенный текст вставляется в позицию курсора в Telegram, ZCode, браузере, Word, Obsidian и других редакторах. Сообщение автоматически не отправляется.
- **Свои горячие клавиши** и режим «нажать — говорить — нажать» вместо удержания.
- **Расшифровка файлов.** WAV/PCM, MP3, FLAC, AAC, M4A/MP4, Ogg/Vorbis, Ogg и WebM с Opus. Чтение через Symphonia, без FFmpeg.
- **Языки:** русский, английский, украинский и автоопределение (TinyLID).
- **Silero VAD** отсекает тишину и определяет конец реплики.
- **Очистка текста:** удаление звуков заминки («э-э», «ммм»), отдельно включаемый словарь слов-паразитов и фраз, копирование/сохранение исходного текста и таймкодов слов.
- **Индикатор распознавания** поверх окон: «Слушаю» → «Завершаю диктовку», не забирает фокус и не показывает текст записи.
- Светлая, тёмная и системная темы; работа из системного трея.

## Сборка

Из корня репозитория (Git Bash, Windows x64):

```bash
rustup toolchain install 1.101.0-x86_64-pc-windows-gnu --profile minimal
bash rust/TinyAsrTalkToText/cargo.sh test --locked --release
bash rust/TinyAsrTalkToText/cargo.sh build --locked --release
```

Нужны `rustup`, GNU `windres` и `dlltool` (например, w64devkit в `PATH`). Результат: `rust/TinyAsrTalkToText/target/release/TinyAsrTalkToText.exe`. Подробности, настройки и командный режим — в [README проекта](rust/TinyAsrTalkToText/README.md).

## Структура

| Путь | Назначение |
|---|---|
| `rust/TinyAsrTalkToText/` | Исходный код приложения, тесты, лицензии компонентов |
| `assets/models/` | Сжатые модели: TinyASR RU/EN/UK, TinyLID, Silero VAD |
| `assets/examples/` | Встроенный пример речи для кнопки «Тест речи» |
| `native/vendor/tinyasr/` | Исходники TinyASR (ревизия `8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0`) без моделей всех языков |
| `native/testdata/` | Аудиопример для тестов движка |
| `tools/` | Стенды проверки интерфейса и вставки текста |

## Лицензия

Проект распространяется под **GPL-3.0-or-later**; см. [LICENSE](LICENSE) и [LICENSE-EXCEPTION.md](LICENSE-EXCEPTION.md). TinyASR и поставляемые модели также под GPL-3.0-or-later; Silero VAD — MIT. Уведомления и тексты лицензий зависимостей: `rust/TinyAsrTalkToText/licenses/NOTICES.txt`, выгрузка — `TinyAsrTalkToText.exe --licenses файл.txt`.

## История названия

До версии 3.1 приложение называлось «Речь». Настройки прежних версий (`RechRust`, `TinyAsrApp`) переносятся в новый профиль при первом запуске, исходные файлы не изменяются.
