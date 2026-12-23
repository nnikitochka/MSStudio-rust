# Исходники IntelliJ IDEA как референс текущего экрана

Цель исследования: проверить не только цвета, но реальную геометрию, взаимодействия и модель состояний главного окна нового UI. Источник — соседний локальный проект `MSStudio` (ревизия `5697d7c477`); ссылки ниже относительно его корня. Это правила для текущего одного экрана Rust-редактора конфигураций Minecraft, а не разрешение переносить все плагины и сервисы IDEA. Код IDEA и её логотипы/пиктограммы в Rust-приложение не копируются.

## Геометрия и оформление

| Проверенное правило исходников | Источник | Применение в MS Studio |
| --- | --- | --- |
| Фон окна #26282C, островов #191A1C; popup #26282C, border #33353B; активная вкладка #233558 / #2E4D89; неактивная #26282C / #40434A | `platform/platform-resources/src/themes/islands/ManyIslandsDark.theme.json`; `IslandSchemeDark.xml` | Семантические токены в `theme.rs`. Только Island Dark. |
| Радиус острова 10 (исходное значение arc20 — диаметр); промежуток 6, внешний inset 3 на каждой стороне | `platform/platform-impl/src/com/intellij/openapi/application/impl/islands/IslandsUICustomization.kt` (правила island insets/arc, строки 861–875 и 941–963) | Внешний отступ от chrome и соседних островов отделён от их содержимого. |
| Stripe hit target 37×40; видимое заполнение 30×30: top/bottom 5, для left stripe left 5/right 2, для right наоборот | Тема `StripeToolbar.Button`; `platform/platform-impl/src/com/intellij/openapi/wm/impl/SquareStripeButtonLook.kt:62–108` | Отдельный hit-test и paint rect. Цветовое состояние не зависит от того, только ли панель видима. |
| Sidebar фокусная панель — SELECTED (синий #3871E1, белая иконка); видимая, но не фокусная — PUSHED (toolbar pressed overlay white #29); скрытая — NORMAL/hover overlay white #17; tree hover white #10 | `SquareStripeButtonLook.kt:73–98,105–109`; theme ActionButton/ToolWindow colors | Активность и видимость разные поля модели. Цвета overlays скомпозированы на соответствующих поверхностях. |
| Нормальный хедер 40, toolbar button 30×30; системная TitlePane.Button 40×40; icon ≈20, radius 6 | `platform/platform-impl/src/com/intellij/openapi/wm/impl/customFrameDecorations/header/CustomHeader.kt`; `ManyIslandsDark.theme.json` | Нативные системные controls имеют собственные размеры и restore icon. |
| Tab pill, radius около 6, высота normal 28, padding 4; строка дерева normal 24, UI font 13, editor mono 13 | `IslandsTabPainter.kt:167–192`, `IslandsUICustomization.kt`, theme | Сохранена плотность и прямоугольная геометрия. Используются Inter Regular и Inter Bold из референса, JetBrains Mono NL Regular той же версии без лигатур (SIL OFL 1.1, лицензия в assets/fonts/OFL.txt). Нативный растеризатор egui и системный fallback могут отличаться от JBR. |

Ширина stripe соответствует кнопке 37 и прозрачной границе 1. Внешняя native resize-зона frameless окна 4 логических px имеет приоритет над clipping системных кнопок, заголовком и боковыми hit targets. Это адаптация к egui/Winit, а не копирование AWT.

## Верхняя панель и системные controls

- Порядок групп установлен в `platform/platform-impl/resources/idea/PlatformActions.xml:816–829`. Project widget слева; Git plugin добавляет VCS group (`plugins/git4idea/shared/resources/intellij.vcs.git.shared.xml:33–35`). Центр по умолчанию свободен при видимых вкладках (`FilenameToolbarWidgetAction.kt:53–60`). Между группами — 10 логических px.
- Правая группа: Run configuration → Run, Debug, Stop, More → Search Everywhere, Settings. Run widget внедряется из `platform/execution-impl/resources/intellij.platform.execution.impl.actions.xml:231–246`. Порядок видимых controls воспроизводится. В демо нет запуска сервера, Git, индекса поиска и настроек, поэтому эти действия отображаются недоступными с русскими подсказками. Не симулировать выполнение.
- `FrameHeader.kt:47–90` переключает Maximize/Restore по состоянию системы; `HeaderClickTransparentListener.kt:8–15` делегирует drag нативному заголовку. В Rust системные команды изолированы в window adapter, не в модели панели.
- При малой ширине toolbar не должен перекрывать группы. Сжимаются/скрываются необязательные элементы до того, как пострадают системные controls и область перемещения. Специфичные для MS Studio плашки сборок высотой 26 вписываются в 40px header, используют палитру Islands; активная сборка, кнопка «+», меню скрытых сборок и область перемещения остаются доступны.

## Инструментальные панели

- Native-like click на rail скрывает уже видимую панель независимо от того, в фокусе ли она; скрытую открывает и активирует: `SquareStripeButton.kt:391–415`.
- Keyboard activation Alt+1 (Project) или Alt+F12 (Terminal) сперва активирует открытую, но пассивную панель; повторное действие скрывает активную: `platform/platform-impl/src/com/intellij/ide/actions/ActivateToolWindowAction.kt:145–175`. Это отдельное семантическое действие.
- Header click активирует содержимое, double-click maximizes/restores docked panel вдоль её оси: `ToolWindowHeader.kt:203–248`, `ToolWindowPane.kt:448–455,545–558`. Максимизация tool window ограничена splitter min/max и не разворачивает всё нативное окно; исходная пропорция возвращается при восстановлении.
- `ToolWindowPane.kt:167–222`: визуально нет линии разделителя, есть зона перетаскивания 6 логических px, минимальное значение splitter — 30. `WindowInfoImpl.kt`: weight, не pixel width; bottom default 0.33, left reference 0.25. При обычном (non-widescreen) режиме нижний Terminal занимает ширину между рейлами. В Rust ratios нормализованы в базисные пункты; геометрия вычисляется только представлением, ограничивается viewport и не перезаписывает saved weight от одного изменения размера окна.
- Другие plugin-specific tool windows не отвязываются от реального product функционала.

## Типографика

- `IntUiBridgeText.kt` (`retrieveDefaultTextStyle`, `retrieveEditorTextStyle`) указывает Inter 13 для UI и JetBrains Mono 13 для редактора; `FontPreferences.java` выбирает JetBrains Mono на JetBrains Runtime. Для Inter используем те же файлы из ресурсов Jewel; редактор использует официальный вариант JetBrains Mono NL без лигатур.
- `TerminalFontSettingsService.kt` (`noStateLoaded`) наследует шрифт консоли, а `AbstractColorsScheme.java` по умолчанию связывает настройки консоли с редактором. В MS Studio текст вывода терминала также использует JetBrains Mono NL 13.
- Отсутствующие глифы, в том числе эмодзи, дополняет установленный в ОС шрифт через eframe, не смена основных семейств. Java/JBR и egui используют разные растеризаторы, поэтому форма, цвет и покрытие составных эмодзи могут различаться.

## Дерево и вкладки

- Геометрия дерева при 100%: `ManyIslandsDark.theme.json:1229–1241` задаёт normal rowHeight=24, border=4,12,4,12 и 16px chevron. Родительская Dark → Darcula наследует `leftChildIndent=7, rightChildIndent=11` (`darcula.theme.json:740–747`); `ClassicPainter.java:37–55,94–105` учитывает половину ширины control (8), поэтому шаг = max(7,8)+11 = 19. `TreeUtil.java:1295–1308` и `AbstractProjectViewPaneWithAsyncSupport.java:168–169`: скрытый корень, показ handles, первый видимый узел соответствует d=1. `SimpleColoredComponent.java:129–133,790–803,842–856,1123–1129`: внутренний отступ 2, полотно иконки 16, gap 2 перед текстом и граница 1; отсюда x стрелки = 12+19*n, x иконки = 33+19*n, x текста = 52+19*n (n — видимая глубина с нуля). Стрелки/иконки от верхнего края строки отстоят на 4. `DefaultTreeUI.java:97,350–396`, `JBUI.java:2515–2541`: выделение с боковыми отступами 12, арка 8 (радиус 4), без межстрочных пробелов. `UISettingsState.kt:139–140`: compact indents и guides выключены.
- Заголовок Project: `JBUI.java:1179–1207` — высота 41, label left 12, toolbar right 8; `ToolWindowHeader.kt:181–202,337–342,393` — центрированная toolbar, кнопка скрытия; `ActionToolbar.java:79` — минимальная кнопка 22×22, не 30×30 из главной панели. Не добавлять неработающие controls ради внешнего вида.
- Модуль и Gradle source set в дереве выделяются жирным (`AbstractModuleNode.java:30–43`, `plugins/gradle/java/src/projectView/GradleModuleDirectoryDecorator.kt:28–33`). Для текущего демо сохраняется имя файла с расширением и семантическая пиктограмма Kotlin-класса; это не реализация PSI и не импорт Gradle.
- Файловые контуры подбираются по семантике данных: размеры и цвета `platform/icons/src/expui/nodes/{folder,module,sourceRoot,package,resourcesRoot}_dark.svg`, `fileTypes/{yaml,properties,markdown}_dark.svg` и `general/chevron{Right,Down}_dark.svg`; neutral stroke #CED0D6 переназначается Islands на icon-default-stroke #C3C5CB. Собственная Rust-отрисовка, без копирования фирменных эмблем. Точное совпадение координат не означает точное совпадение пикселей: растеризация текста и самостоятельные глифы отличаются.
- `AbstractProjectViewPaneWithAsyncSupport.java:168–180`: обычный клик выделяет строку; двойной клик/Enter открывают файл. `ProjectViewState.kt:34–35`: раскрытие папки по имени по умолчанию double-click, отдельный disclosure arrow immediate. Автоматическое открытие при выделении — отдельная опция, по умолчанию false.
- `TabLabel.kt:125–166`: вкладка выбирается на primary press; X закрывает только эту вкладку, не открывая её обратно. Tab context menu поддерживает доступные действия. Double-click `EditorTabbedContainer.kt:354–401` / `HideAllToolWindowsAction.kt:14–30` скрывает или восстанавливает ранее видимые панели.
- `platform/platform-resources/src/keymaps/$default.xml` (Linux): Ctrl+F4 закрывает вкладку при фокусе редактора или скрывает активную панель, Alt+Left/Right переходят между вкладками, Ctrl+Tab — switcher, Esc возвращает focus в редактор, Shift+Esc скрывает активную панель, Ctrl+Shift+F12 скрывает/восстанавливает все панели. Alt+1/F12 активируют соответствующую tool window. Демо содержит только доступные операции, не полный редактор или language server.

## Status bar / navigation

В `platform/platform-impl/resources/intellij.platform.ide.impl.xml:1671–1691` регистрируются position, line separator, encoding, read-only status, notifications и условные дополнительные widgets. Breadcrumb снизу по умолчанию; `NavBarItemComponent.kt:98–161` предусматривает popup/activate/context menu. В демо отображаются position/line ending/UTF-8, read-only, цепочка каталогов; активный file breadcrumb может показать выбранный файл в дереве. Недоступные dropdown и уведомления не эмулируют сервисы. Путь, имена файлов и код — технические данные, а не локализуемый пользовательский текст.

## Отличие локального Java-форка от upstream IDEA

У пользовательского Java-форка есть собственные продуктовые окна: `Files` (слева), `Plugins` (слева), `Logs` (справа), `Hex` (снизу), регистрация в `msstudio-customization/ide-customization/resources/intellij.msstudio.ide.customization.xml:26–42`. `ProjectFrameCapabilitiesProvider.kt:16–29` ограничивает стандартный Project для server folder. Это отдельные функции продукта, а не универсальная геометрия нового UI. Текущий Rust shell с демонстрационными Project, Terminal и File Details не реализует эти продуктовые сервисы и не выдаёт Details за Structure либо Logs. Добавление самих сервисов — отдельная согласованная задача.

## Область подтверждения

Референсные метрики и условия поведения установлены чтением локальных исходников. Совпадение всех пикселей и работа всех функций IDEA не заявляются: это исходный односценовый демо-shell с шаблонными файлами. Тестировать соответствие отдельными UI/state тестами и реальным нативным окном на Wayland/X11; для оконных resize обязательно последовательные жесты без искусственной очистки предыдущего drag.
