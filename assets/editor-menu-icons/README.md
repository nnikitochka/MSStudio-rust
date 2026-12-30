# Пиктограммы меню редактора и скрытия панели

Неизменённые SVG из `platform/icons/src/expui/general/` IntelliJ IDEA:
`cut_dark.svg`, `copy_dark.svg`, `paste_dark.svg`, `chevronRight_dark.svg`, `hide_dark.svg`.
В исходниках сохранены copyright JetBrains s.r.o. and contributors и ссылка
на Apache License 2.0. При распространении приложения хранить вложенные
`LICENSE-APACHE-2.0.txt` и `NOTICE.txt` вместе с другими текстами лицензий.

Альфа-атласы `atlas-{16,20,24,32,48}.alpha` получены из исходных SVG
скриптом `tools/render-editor-menu-icons.py` (`rsvg-convert` 2.63.5, Python Pillow).
Порядок слева направо — Cut, Copy, Paste, Chevron, Hide. Вокруг каждой пиктограммы
прозрачный пиксель. В исходнике SVG пиктограммы имеют собственный RGB;
альфа-атлас сохраняет их контур и использует фактический цвет темы меню.
Скрипт нужен только для обновления этих небольших встроенных ресурсов;
сборка и работа программы не требуют SVG-библиотеки, Python или librsvg.
