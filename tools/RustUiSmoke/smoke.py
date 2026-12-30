"""Native TinyAsrTalkToText UI smoke. Run with --self-test (no UI) or --run EXE (confirmed slot)."""
import argparse
import ctypes as C
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import traceback

ROOT = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT))  # only our sibling module, also when using python -I
import win32 as ui

TERM = 'сегодня'
WORD = re.compile(r'\bсегодня\b', re.I)
STAMP = r'\d{2}:[0-5]\d:[0-5]\d\.\d{3}'
ROW = re.compile(rf'\[({STAMP}) – ({STAMP})\] (\S.*)')
MAIN = ['Button', 'Button', 'ComboBox', 'Button', 'ComboBox', *['Button'] * 9,
        'Edit', 'Button', 'Button', 'ComboBox', 'Static']
EDITOR = ['Button'] * 4 + ['ComboBox', 'Button', 'Button', 'ComboBox', 'Button', 'Button', 'Edit', 'Button', 'Button', 'Button']


def require(condition, message):
    if not condition:
        raise ValueError(message)


def expected_clean(original):
    # Independent oracle for this fixture, not a copy of the app's cleanup engine.
    # Preserve punctuation, case and gaps outside the seam. The next word at a
    # sentence start takes the capital of the deleted word.
    require(WORD.search(original), 'В исходнике нет отдельного слова «сегодня»')
    def remove(m):
        prefix = original[:m.start()].rstrip()
        next_letter = m.group(1)
        return next_letter.upper() if not prefix or prefix.endswith(('.', '!', '?')) else next_letter
    return re.sub(r'\bсегодня\b[, ]*([^\W\d_])', remove, original, flags=re.I)


def timestamps(text, original):
    prev, words, duration = '', [], False
    for line in text.splitlines():
        row = ROW.fullmatch(line)
        require(row, f'Неверный формат времён: {line!r}')
        start, end, word = row.groups()
        require(prev <= start <= end, f'Неверный порядок времени: {line}')
        duration |= start < end
        words.append(word)
        prev = start
    require(len(words) >= 3 and duration, 'Нет нескольких слов с реальными интервалами')
    # The renderer may attach punctuation, but not invent/drop/reorder tokens.
    require(''.join(words) == ''.join(original.split()), 'Слова с метками не соответствуют исходнику')
    return len(words)


def controls(app, parent, first, types):
    for number, cls in enumerate(types, first):
        got = ui.class_name(app.control(parent, number))
        require(got.lower() == cls.lower(), f'ID {number}: ожидался {cls}, получен {got}')


def prefs(app, ed):
    return {'paste': bool(app.msg(app.control(ed, 206), 0xF0)),
            'hesitations': bool(app.msg(app.control(ed, 208), 0xF0)),
            'fillers': bool(app.msg(app.control(ed, 209), 0xF0)),
            'dictionary': app.text(ed, 210).splitlines(),
            'show_overlay': bool(app.msg(app.control(ed, 213), 0xF0))}


def editor(app, main):
    app.click(main, 103)
    ed = app.wait(f'Окно {ui.SETTINGS_CLASS} не открылось', lambda: app.window(ui.SETTINGS_CLASS))
    require(app.text(ed) == f'Настройки · {ui.BRAND}', 'Неверный заголовок настроек')
    require(ui.owner(ed, 4) == main and not ui.enabled(main), 'Нет связи модального окна с главным')
    controls(app, ed, 200, EDITOR)
    return ed


def configure(app, main, hesitations, fillers):
    ed = editor(app, main)
    for number, desired in [(206, False), (208, hesitations), (209, fillers), (213, True)]:
        h = app.control(ed, number)
        if app.msg(h, 0xF0) != desired:  # BM_GETCHECK
            require(ui.visible(h) and ui.enabled(h), f'Недоступен флажок {number}')
            app.msg(h, 0xF5)  # BM_CLICK updates the native checkbox
        require(app.msg(h, 0xF0) == desired, f'Не переключился флажок {number}')
    buf = C.create_unicode_buffer(TERM)
    require(app.msg(app.control(ed, 210), 0xC, 0, C.addressof(buf)), 'Не введён словарь')
    app.click(ed, 211)
    def saved():
        dialog = app.window('#32770')
        if dialog and ui.owner(dialog, 4) == ed:
            msg = next((s for n in (65535, -1) if ui.get_item(dialog, n)
                        and (s := app.text(dialog, n))), 'сообщение об ошибке')
            raise RuntimeError(f'{ui.SETTINGS_CLASS}: {msg}')
        return not app.window(ui.SETTINGS_CLASS) and ui.enabled(main)
    app.wait('Сохранение не закрыло настройки', saved)


def scenario(exe, run, log, timeout):
    profile, tmp = run / 'local', run / 'tmp'
    profile.mkdir(); tmp.mkdir()
    digest = fingerprint(exe)
    log.update(exe=str(exe), sha256=digest, localappdata=str(profile), starts=[], checks=[], captures=[])
    def check(name, **data):
        log['checks'].append(dict(check=name, **data))
        print('OK', name, flush=True)
    def capture(app, h, label):
        try:
            ui.capture(app.name, app.pid, h, run / (label + '.bmp'))
            log['captures'].append(label + '.bmp')
        except (OSError, subprocess.SubprocessError) as exc:
            log.setdefault('capture_warnings', []).append(f'{label}: {exc}')
    wanted = dict(paste=False, hesitations=False, fillers=True, dictionary=[TERM], show_overlay=True)
    old = profile / 'RechRust' / 'settings.json'
    legacy = profile / 'TinyAsrApp' / 'settings.json'
    current = profile / ui.BRAND / 'settings.json'
    old.parent.mkdir(); legacy.parent.mkdir()
    seed = dict(theme='light', show_overlay=False, dictionary=['как бы', 'значит'],
                modifiers=6, key=134, toggle=True, future={'data': [1, 'тест', None]})
    old.write_text(json.dumps(seed, ensure_ascii=False), encoding='utf-8')
    legacy.write_text('{"Theme":2}', encoding='utf-8')
    sources = {p: p.read_bytes() for p in (old, legacy)}
    clean = run / 'clean'
    clean.mkdir()
    with ui.desktop() as desk:
        for launch in (0, 1, 2, 3):
            require(fingerprint(exe) == digest, 'EXE заменён между запусками')
            app = ui.App(exe, clean if launch == 0 else profile, tmp, desk)
            log['starts'].append(app.pid)
            main = None
            try:
                main = app.wait(f'Главное окно {ui.MAIN_CLASS} не появилось', lambda: app.window(ui.MAIN_CLASS), 30)
                require(app.text(main) == ui.BRAND, 'Неверный заголовок главного окна')
                controls(app, main, 100, MAIN)
                theme = app.control(main, 102)
                def select_theme(index, name):
                    require(app.msg(theme, 0x014E, index) == index, f'Не удалось выбрать тему {name}')  # CB_SETCURSEL
                    app.msg(main, 0x0111, (1 << 16) | 102, theme)  # WM_COMMAND: CBN_SELCHANGE
                    saved = json.loads(current.read_text('utf-8'))
                    require(saved['theme'] == name, f'Не сохранена тема {name}')
                    require(all(saved[k] == seed[k] for k in ('modifiers', 'key', 'toggle', 'future')),
                            'Потеряны хоткей или дополнительные поля')
                if launch == 0:
                    require(app.msg(theme, 0x0147) == 0, 'При чистом запуске не выбрана системная тема')
                    app.finish(main)
                    defaults = json.loads((clean / ui.BRAND / 'settings.json').read_text('utf-8'))
                    require(defaults['theme'] == 'system' and defaults['show_overlay'], 'Неверные умолчания')
                    require(not (clean / old.parent.name).exists() and not (clean / legacy.parent.name).exists(),
                            'При чистом запуске создан старый профиль')
                    check('Чистый запуск создаёт только новый профиль с системной темой и индикатором')
                    continue
                if launch == 3:
                    require(app.msg(theme, 0x0147) == 0, 'Системная тема не восстановилась')
                    app.finish(main)
                    check('Системная тема восстановлена после второго перезапуска')
                    continue
                if launch == 2:
                    require(app.msg(theme, 0x0147) == 2, 'Тёмная тема не восстановилась при запуске')
                    check('Выбранная тема восстановлена после перезапуска')
                    ed = editor(app, main)
                    restored = prefs(app, ed)
                    require(restored == wanted, f'Перезапуск: ожидалось {wanted}, получено {restored}')
                    check('Настройки прочитаны новым процессом через UI', **restored)
                    capture(app, ed, '02-restored-settings')
                    app.click(ed, 212)
                    select_theme(0, 'system')
                    app.finish(main)
                    continue
                require(app.msg(theme, 0x0147) == 1, 'Светлая тема не перенесена')
                migrated = json.loads(current.read_text('utf-8'))
                require(all(migrated.get(k) == v for k, v in seed.items()), 'Неполная миграция настроек')
                ed = editor(app, main)
                initial = prefs(app, ed)
                checked = {n for n in (200, 201, 202, 203, 205) if app.msg(app.control(ed, n), 0xF0)}
                require(checked == {200, 203, 205} and app.text(ed, 204) == 'F23',
                        'В настройках не восстановлены Ctrl + Shift + F23 и режим переключения')
                require(not initial['show_overlay'] and initial['dictionary'] == seed['dictionary'],
                        'Индикатор или словарь не восстановлен в интерфейсе')
                app.click(ed, 212)
                capture(app, main, '00-light-migrated')
                check('Миграция Rust-профиля: светлая тема, словарь, хоткей, индикатор и дополнительные поля')
                select_theme(2, 'dark')
                check('Найдены все 19 контролов главного окна, выбрана тёмная тема')
                require(not ui.visible(app.control(main, 109)), 'Демо видно на странице диктовки')
                configure(app, main, False, False)
                app.click(main, 101)
                require(not ui.visible(app.control(main, 107)), 'Кнопка диктовки осталась на странице файлов')
                require(not ui.enabled(app.control(main, 113)) and app.text(main, 114) == '', 'До демо уже есть результат')
                require(not app.window(ui.OVERLAY_CLASS), 'Индикатор показан до начала распознавания')
                app.click(main, 109)
                app.wait('Не появился индикатор распознавания', lambda: app.window(ui.OVERLAY_CLASS), timeout)
                # A fast demo can complete before the first poll. Wait for final UI,
                # not for a transient busy flag. Never accept a partial transcript.
                def ready():
                    return ui.enabled(app.control(main, 109)) and ui.enabled(app.control(main, 113)) and app.text(main, 114)
                app.wait('Демо не выдало итоговый результат и время слов', ready, timeout)
                app.wait('Индикатор не исчез после окончания', lambda: not app.window(ui.OVERLAY_CLASS))
                check('Индикатор появился во время распознавания и исчез по завершении')
                app.click(main, 112)
                original = app.text(main, 114)
                require(all(x in original.casefold() for x in ('погода', 'микрофон')) and WORD.search(original),
                        f'Не распознан русский демопример: {original!r}')
                check('Распознан встроенный русский пример', original=original)
                def view(number):
                    app.click(main, number)
                    return app.text(main, 114)
                times = view(113)
                check('Временные метки соответствуют исходнику', rows=timestamps(times, original), timestamps=times)
                require(view(111) == original, 'При выключенной очистке текст изменён')
                expected = expected_clean(original)
                require(not WORD.search(expected) and expected != original, 'Неизвестная позиция словарного слова в демо')
                for sounds, dictionary, target in [(False, True, expected), (True, False, original), (False, True, expected)]:
                    configure(app, main, sounds, dictionary)
                    actual = view(111)
                    require(actual == target, f'Очистка: ожидалось {target!r}, получено {actual!r}')
                    require(view(112) == original and view(113) == times, 'Настройки изменили исходник или метки времени')
                    check('Переключение очистки без повторного распознавания', hesitations=sounds, fillers=dictionary, cleaned=actual)
                view(111)
                capture(app, main, '01-cleaned')
                app.finish(main)
                saved = json.loads(current.read_text('utf-8'))
                require(all(saved.get(k) == v for k, v in wanted.items()), 'Сохранённый JSON не соответствует UI')
                check('Настройки записаны внутри тестового LOCALAPPDATA')
            except Exception:
                if main and app.poll() is None:
                    try:
                        log['last_status'] = app.text(main, 118)
                        capture(app, app.window(ui.SETTINGS_CLASS) or main, 'failure')
                    except (OSError, RuntimeError, ValueError):
                        pass
                raise
            finally:
                app.dispose()
    require(all(p.read_bytes() == original for p, original in sources.items()), 'Старые профили изменены')
    check('Оба старых профиля сохранены без изменений')


def fingerprint(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def self_test():
    sample = 'Сегодня хорошая погода. Проверяем микрофон.'
    rows = '\r\n'.join(f'[00:00:0{i}.000 – 00:00:0{i}.100] {w}' for i, w in enumerate(sample.split()))
    require(expected_clean(sample) == 'Хорошая погода. Проверяем микрофон.', 'Оракул очистки')
    require(expected_clean('А сегодня тепло.') == 'А тепло.', 'Очистка внутри предложения')
    require(len(MAIN) == 19 and len(EDITOR) == 14, 'Карта ID')
    require(timestamps(rows, sample) == 5, 'Оракул времени')
    for bad in [rows.replace('погода.', 'вода.'), rows.replace('01.100', '00.000'), '', rows.splitlines()[1] + '\n' + rows]:
        try:
            timestamps(bad, sample)
        except ValueError:
            continue
        raise ValueError('Приняты повреждённые метки времени')
    print('OK: карта 33 контролов, удаление слова, корректные и повреждённые метки. UI не запускался.')


def cli():
    p = argparse.ArgumentParser(description=__doc__)
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument('--self-test', action='store_true')
    mode.add_argument('--run', type=Path, metavar='RELEASE_EXE', help='только после подтверждения UI-слота')
    p.add_argument('--timeout', type=int, default=180, help='предел ожидания демо в секундах')
    args = p.parse_args()
    if args.self_test:
        self_test()
        return 0
    exe = args.run.resolve(strict=True)
    require(exe.is_file() and exe.suffix.lower() == '.exe', 'Требуется путь к готовому Release EXE')
    require(args.timeout > 0, 'Тайм-аут должен быть положительным')
    runs = ROOT / 'runs'; runs.mkdir(exist_ok=True)
    run = Path(tempfile.mkdtemp(dir=runs, prefix=datetime.now().strftime('%Y%m%d-%H%M%S-')))
    log = {'started_utc': datetime.now(timezone.utc).isoformat(), 'result': 'FAIL'}
    try:
        scenario(exe, run, log, args.timeout)
        log['result'] = 'PASS'
    except Exception as exc:
        log['error'] = f'{type(exc).__name__}: {exc}'
        log['traceback'] = traceback.format_exc()
        print(log['error'], file=sys.stderr)
    finally:
        log['ended_utc'] = datetime.now(timezone.utc).isoformat()
        report = run / 'evidence.json'
        report.write_text(json.dumps(log, ensure_ascii=False, indent=2), encoding='utf-8')
        print(f'{log["result"]}: {report}')
    return int(log['result'] != 'PASS')


if __name__ == '__main__':
    sys.exit(cli())
