"""Standalone Qt composer fixture. No Telegram process, account or chat is used."""
import os
import sys

if len(sys.argv) == 4:
    # Windows venv launchers can add a second PID. Start base Python with -I
    # and point it only at the explicitly selected Qt installation instead.
    sys.path.append(sys.argv[3])
if sys.argv[1] == 'qt5':
    from PyQt5.QtCore import QTimer, QT_VERSION_STR
    from PyQt5.QtWidgets import QApplication, QTextEdit, QLineEdit, QWidget, QVBoxLayout
else:
    from PyQt6.QtCore import QTimer, QT_VERSION_STR
    from PyQt6.QtWidgets import QApplication, QTextEdit, QLineEdit, QWidget, QVBoxLayout

app = QApplication([])
case = os.environ.get("RECH_SMOKE_CASE", "")
root = QWidget()
layout = QVBoxLayout(root)
if case == 'password':
    edit = QLineEdit(root)
    edit.setEchoMode(QLineEdit.EchoMode.Password if hasattr(QLineEdit, 'EchoMode') else QLineEdit.Password)
    edit.setText('до[]после')
    read = edit.text
else:
    edit = QTextEdit(root)
    edit.setPlainText('до[]после')
    edit.setReadOnly(case == 'readonly')
    cursor = edit.textCursor()
    cursor.setPosition(3)
    edit.setTextCursor(cursor)
    read = edit.toPlainText
layout.addWidget(edit)
second = QTextEdit(root)
layout.addWidget(second)
if case == 'switch':
    # Same process, same native HWND, different accessible editor.
    def switch():
        second.setFocus()
        if second.hasFocus():
            root.setWindowTitle(sys.argv[2] + '-ready-switched')
    QTimer.singleShot(4200, switch)
if case == 'window':
    edit.setParent(None)
    root = edit
root.setWindowTitle(sys.argv[2] + '-ready')
root.show()
edit.setFocus()

def changed():
    if case in ('password', 'readonly', 'switch', 'window'):
        root.setWindowTitle(sys.argv[2] + '-unexpected-input')
    elif read() == 'до[Диктовка №7]после':
        root.setWindowTitle(sys.argv[2] + '-pass')

edit.textChanged.connect(changed)
if case != 'window':
    second.textChanged.connect(changed)
QTimer.singleShot(18000, app.quit)
print('Qt', QT_VERSION_STR, flush=True)
(app.exec if hasattr(app, 'exec') else app.exec_)()
