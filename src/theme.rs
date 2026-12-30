//! Presentation tokens. Changing the palette doesn't change layout or workspace state.

pub(crate) struct Palette {
    pub markdown: MarkdownPalette,
    pub window: u32,
    pub island: u32,
    pub alternate: u32,
    pub outline: u32,
    pub log_duration_border: u32,
    pub header_divider: u32,
    pub primary: u32,
    pub tree_cut: u32,
    pub muted: u32,
    pub secondary: u32,
    pub icon: u32,
    pub selection: u32,
    pub hover: u32,
    pub row_hover: u32,
    pub tab_hover: u32,
    pub toolbar_hover: u32,
    pub toolbar_pressed: u32,
    pub toolbar_border: u32,
    pub run_icon: u32,
    pub run_active: u32,
    pub run_stop: u32,
    pub run_more: u32,
    pub popup: u32,
    pub completion_background: u32,
    pub completion_selection: u32,
    pub completion_match: u32,
    pub completion_text: u32,
    pub completion_property: u32,
    pub completion_property_background: u32,
    pub completion_border: u32,
    pub completion_more: u32,
    pub menu_disabled: u32,
    pub inactive_selection: u32,
    pub inactive_tab: u32,
    pub inactive_tab_border: u32,
    pub tab: u32,
    pub tab_border: u32,
    pub tab_dimmed_text: u32,
    pub tab_close_icon: u32,
    pub tab_close_icon_hover: u32,
    pub tab_close_hover_background: u32,
    pub tab_dirty_marker: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub danger: u32,
    pub success: u32,
    pub dependency_trace_leaf: u32,
    pub dialog_primary: u32,
    pub warning: u32,
    pub scroll_thumb: u32,
    pub scroll_thumb_hover: u32,
    pub scroll_track_hover: u32,
    pub scroll_thumb_border_hover: u32,
    pub tab_scroll_thumb: u32,
    pub tab_scroll_thumb_hover: u32,
    #[cfg(test)]
    pub language: u32,
    pub editor: EditorPalette,
    pub terminal: msstudio::terminal::TerminalPalette,
    pub tree: TreePalette,
}

/// Цвета файловых пиктограмм, отдельно от подсветки текста и редактора.
pub(crate) struct TreePalette {
    pub disclosure: u32,
    pub folder_fill: u32,
    pub root_stroke: u32,
    pub root_fill: u32,
    #[cfg(test)]
    pub source_set: u32,
    #[cfg(test)]
    pub resource: u32,
    #[cfg(test)]
    pub source_stroke: u32,
    #[cfg(test)]
    pub source_fill: u32,
    pub yaml_stroke: u32,
    pub yaml_fill: u32,
}

pub(crate) struct EditorPalette {
    pub text: u32,
    pub gutter: u32,
    pub gutter_active: u32,
    pub unused_element: u32,
    pub usage_lens: u32,
    pub usage_lens_hover: u32,
    pub fold_icon: u32,
    pub folded_text: u32,
    pub folded_background: u32,
    pub gutter_divider: u32,
    pub guide_active: u32,
    pub brace_matched: u32,
    pub brace_unmatched: u32,
    pub current_line: u32,
    pub selection: u32,
    pub inactive_selection: u32,
    pub caret: u32,
    pub find_result: u32,
    pub selection_occurrence: u32,
    pub selection_occurrence_stripe: u32,
    pub find_field: u32,
    pub find_border: u32,
    pub find_control_border: u32,
    pub find_error_text: u32,
    pub find_icon: u32,
    pub find_chevron: u32,
    pub find_disabled_icon: u32,
    pub find_toggle: u32,
    pub find_toggle_hover: u32,
    pub inspection_ok: u32,
    pub inspection_error: u32,
    pub inspection_warning: u32,
    pub inspection_foreground: u32,
    pub inspection_arrow: u32,
    pub inspection_hover: u32,
    pub inspection_pressed: u32,
    pub find_hover_alpha: u8,
    pub find_pressed_alpha: u8,
    pub keyword: u32,
    pub string: u32,
    pub number: u32,
    pub comment: u32,
    pub function: u32,
    pub script_command: u32,
    pub yaml_comment: u32,
    pub todo: u32,
    pub todo_stripe: u32,
    pub comment_link_idle: u32,
    pub yaml_reference: u32,
    pub properties_separator: u32,
    pub properties_invalid_escape: u32,
    pub json_property_key: u32,
    pub link: u32,
    pub error: u32,
}

// Исходный цвет chevronRight_dark.svg в меню редактора IDEA.
pub(crate) const EDITOR_MENU_ARROW_COLOR: u32 = 0xb4b8bf;

pub(crate) const ISLAND_DARK: Palette = Palette {
    markdown: MarkdownPalette {
        text: 0xbcbec4,
        syntax: 0x73767c,
        link: 0x71a1fe,
        code: 0x2b2d30,
        quote: 0x3c506f,
        highlight: 0x5a4a14,
        divider: 0x60636a,
    },
    window: 0x26282c,
    island: 0x191a1c,
    alternate: 0x212326,
    outline: 0x33353b,
    log_duration_border: 0x4c4f56,
    // ManyIslandsDark: ToolWindow.Header.borderColor и EditorTabs.underTabsBorderColor.
    header_divider: 0x26282c,
    // Reworked IDEA terminal (BlockTerminalColors, inherited Darcula scheme).
    terminal: msstudio::terminal::TerminalPalette::with_ansi(
        0xbcbec4,
        0x191a1c,
        0x214283,
        0xbcbec4,
        [
            0x000000, 0xf27481, 0x6bcc62, 0xe0ce70, 0x5594fa, 0xc092fa, 0x47ccbd, 0xced0d6,
            0x4e5157, 0xff6b7a, 0x67ff59, 0xffec1a, 0x3399ff, 0xd970ff, 0x40ffe9, 0xffffff,
        ],
        [
            0x1e1f22, 0xba3f4b, 0x288720, 0xa66900, 0x134ebf, 0x843ae0, 0x008576, 0xced0d6,
            0x4e5157, 0xff475a, 0x48e539, 0xffbf00, 0x1aafff, 0xb459ff, 0x22e5cf, 0xffffff,
        ],
    ),
    primary: 0xd1d3d9,
    tree_cut: 0xa0a0a0,
    muted: 0x9fa2a8,
    secondary: 0x73767c,
    icon: 0xc3c5cb,
    selection: 0x2a4371,
    hover: 0x2e2f30,
    // Source overlays: white #10 on island, white #17 on island/chrome,
    // white #29 and #21 on chrome. These are precomposited opaque colors.
    row_hover: 0x27282a,
    tab_hover: 0x2e2f30,
    toolbar_hover: 0x3a3b3f,
    toolbar_pressed: 0x494b4e,
    toolbar_border: 0x424447,
    // ManyIslandsDark RunWidget aliases.
    run_icon: 0x4e9d6c,
    run_active: 0x338555,
    run_stop: 0xc54e58,
    run_more: 0xafb1b3,
    popup: 0x26282c,
    // IslandSchemeDark LOOKUP_COLOR overrides the general popup background.
    completion_background: 0x27282b,
    // Фактический Islands Dark IU-262 (кадр lookup), List.activeSelection.
    completion_selection: 0x2a4371,
    completion_match: 0x538af9,
    completion_text: 0xbcbec4,
    completion_property: 0xb589ec,
    completion_property_background: 0x2f2936,
    completion_border: 0x33353b,
    completion_more: 0x9fa0a6,
    menu_disabled: 0x4c4f56,
    inactive_selection: 0x33353b,
    inactive_tab: 0x26282c,
    inactive_tab_border: 0x40434a,
    tab: 0x233558,
    tab_border: 0x2e4d89,
    // EditorTabs: 70% текста над editor-bg по формуле ColorUtil.blendColorsInRgb.
    tab_dimmed_text: 0xafb1b6,
    tab_close_icon: 0x6f737a,
    tab_close_icon_hover: 0x868a91,
    tab_close_hover_background: 0xf0f1f221,
    tab_dirty_marker: 0x548af7,
    accent: 0x3871e1,
    on_accent: 0xffffff,
    danger: 0xa63640,
    success: 0x73bd79,
    dependency_trace_leaf: 0xf2d468,
    // Явное решение владельца: положительное действие модального окна.
    // Белый текст на тёмно-зелёной заливке, не цвет статуса.
    dialog_primary: 0x2d764b,
    warning: 0xe7b570,
    // RGBA: ManyIslandsDark ScrollBar.Transparent и ScrollBarPainter для вкладок.
    scroll_thumb: 0x80808059,
    scroll_thumb_hover: 0x8080808c,
    scroll_track_hover: 0x8080801a,
    scroll_thumb_border_hover: 0x2626268c,
    tab_scroll_thumb: 0x434344ff,
    tab_scroll_thumb_hover: 0x535455ff,
    #[cfg(test)]
    language: 0xa78cea,
    tree: TreePalette {
        disclosure: 0xb4b8bf,
        folder_fill: 0x43454a,
        root_stroke: 0x548af7,
        root_fill: 0x25324d,
        #[cfg(test)]
        source_set: 0x009bdb,
        #[cfg(test)]
        resource: 0xf2c55c,
        #[cfg(test)]
        source_stroke: 0xa571e6,
        #[cfg(test)]
        source_fill: 0x2f2936,
        yaml_stroke: 0xdb5c5c,
        yaml_fill: 0x402929,
    },
    editor: EditorPalette {
        // IslandSchemeDark: NOT_USED_ELEMENT_ATTRIBUTES.
        unused_element: 0x6f737a,
        usage_lens: 0x727782,
        usage_lens_hover: 0x71a1fe,
        text: 0xbcbec4,
        gutter: 0x4b5059,
        gutter_active: 0xa1a3ab,
        fold_icon: 0x6f737a,
        folded_text: 0x868991,
        folded_background: 0x393b40,
        gutter_divider: 0x323438,
        guide_active: 0x4e5157,
        brace_matched: 0x43454a,
        brace_unmatched: 0xf75464,
        current_line: 0x1f2024,
        // Islands Dark наследует выделение Darcula без замены цвета глифов.
        selection: 0x214283,
        inactive_selection: 0x4c4f56,
        caret: 0xced0d6,
        // IslandSchemeDark TEXT_SEARCH_RESULT_ATTRIBUTES и ManyIslandsDark Editor.SearchField.
        find_result: 0x114957,
        selection_occurrence: 0x373B39,
        selection_occurrence_stripe: 0x5B786A,
        find_field: 0x212326,
        find_border: 0x26282c,
        find_control_border: 0x40434a,
        find_error_text: 0xf57e84,
        find_icon: 0xced0d6,
        find_chevron: 0xb4b8bf,
        find_disabled_icon: 0x5f6269,
        find_toggle: 0x2e4d89,
        find_toggle_hover: 0x2f5eb9,
        inspection_ok: 0x57965c,
        inspection_error: 0xd64d5b,
        inspection_warning: 0xc29e4a,
        inspection_foreground: 0x9da1a7,
        inspection_arrow: 0x818594,
        inspection_hover: 0x4c5052,
        inspection_pressed: 0x5c6164,
        find_hover_alpha: 0x17,
        find_pressed_alpha: 0x29,
        keyword: 0xcf8e6d,
        string: 0x6aab73,
        number: 0x2aacb8,
        comment: 0x7a7e85,
        function: 0x56a8f5,
        // BASH.EXTERNAL_COMMAND from ShDarcula.xml, inherited by Islands Dark.
        script_command: 0xc57633,
        // YAML Darcula → IslandSchemeDark token inheritance.
        yaml_comment: 0x5f826b,
        todo: 0x8bb33d,
        todo_stripe: 0x73ad2b,
        comment_link_idle: 0x6b6c73,
        yaml_reference: 0xe8bf6a,
        // Properties: прямое наследование цветов Darcula и Islands Dark.
        properties_separator: 0x808080,
        properties_invalid_escape: 0xf75464,
        // JSON.PROPERTY_KEY наследует DEFAULT_INSTANCE_FIELD.
        json_property_key: 0xc77dbb,
        // IslandSchemeDark HYPERLINK_ATTRIBUTES; пользователь хочет синий всегда.
        link: 0x548af7,
        error: 0xfa6675,
    },
};

pub(crate) mod metrics {
    pub const ISLAND_RADIUS: f32 = 10.;
    pub const CONTROL_RADIUS: f32 = 6.;
    // Islands закрашивает по 3 px фона окна с каждой стороны стыка.
    pub const ISLAND_GAP: f32 = 6.;
    pub const ISLAND_INSET: f32 = ISLAND_GAP * 0.5;
    // В IDEA линия цветом острова лежит на первом пикселе фона справа/снизу.
    pub const ISLAND_TRAILING_EDGE: f32 = 1.;
    // ToolWindowPane: dividerWidth=0, registry ide.splitter.mouseZone=6.
    pub const SPLITTER_MOUSE_ZONE: f32 = 6.;
    pub const SPLITTER_MIN: f32 = 30.;
    // Верхняя полоса включает внешний зазор до островов: иначе её содержимое
    // центрируется в 40 px, а видимая полоса заканчивается ниже.
    pub const HEADER_HEIGHT: f32 = 40. + ISLAND_INSET;
    pub const PANE_HEADER_HEIGHT: f32 = 41.;
    pub const STATUS_HEIGHT: f32 = 27.;
    // StripeToolbar.Button 37pt + transparent 1pt toolbar border.
    pub const RAIL_WIDTH: f32 = 38.;
    pub const RAIL_BUTTON_WIDTH: f32 = 37.;
    pub const RAIL_BUTTON_HEIGHT: f32 = 40.;
    pub const TOOLBAR_BUTTON_SIZE: f32 = 30.;
    pub const TITLE_BUTTON_SIZE: f32 = 40.;
    pub const TITLE_ICON_SIZE: f32 = 20.;
    pub const PROJECT_DIALOG_WIDTH: f32 = 480.;
    pub const DIALOG_CONTROL_HEIGHT: f32 = 28.;
    pub const DIALOG_BUTTON_WIDTH: f32 = 88.;
    pub const TOOLBAR_GROUP_GAP: f32 = 10.;
    pub const TOOLBAR_DRAG_MIN: f32 = 32.;
    pub const RUN_WIDGET_TRAILING: f32 = 16.;
    pub const RUN_WIDGET_SELECTOR_MIN: f32 = 48.;
    pub const RUN_WIDGET_SELECTOR_MAX: f32 = 180.;
    pub const RUN_WIDGET_BUTTON_INSET: f32 = 2.;
    // Плашки сборок в пределах 40px header, c фиксированными +/overflow.
    pub const ROOT_CHIP_HEIGHT: f32 = 26.;
    pub const ROOT_CHIP_BUTTON_SIZE: f32 = 26.;
    pub const ROOT_CHIP_PADDING: f32 = 8.;
    pub const ROOT_CHIP_GAP: f32 = 4.;
    pub const ROOT_CHIP_MIN_WIDTH: f32 = 48.;
    pub const ROOT_CHIP_MAX_WIDTH: f32 = 140.;
    pub const TREE_ROW_HEIGHT: f32 = 24.;
    // LookupCellRenderer / ScrollingUtil, normal IDEA density.
    pub const COMPLETION_ROW_HEIGHT: f32 = 24.;
    pub const COMPLETION_VISIBLE_ROWS: usize = 11;
    pub const COMPLETION_BODY_INSET: f32 = 4.;
    pub const COMPLETION_TEXT_INSET: f32 = 32.;
    pub const COMPLETION_ICON_CENTER: f32 = 19.5;
    pub const COMPLETION_TYPE_INSET: f32 = 17.;
    pub const COMPLETION_FOOTER_HEIGHT: f32 = 32.;
    pub const COMPLETION_FOOTER_INSET: f32 = 12.;
    pub const COMPLETION_BOTTOM_INSET: f32 = 3.;
    pub const COMPLETION_MIN_WIDTH: f32 = 317.;
    pub const COMPLETION_PARTIAL_ROW: f32 = 0.5;
    pub const COMPLETION_SELECTION_RADIUS: f32 = 4.;
    pub const COMPLETION_MAX_WIDTH: f32 = 500.;

    pub const NOTIFICATION_DOT_RADIUS: f32 = 3.;
    pub const NOTIFICATION_DOT_OFFSET: f32 = 7.;
    pub const NOTIFICATION_LIST_INSET: i8 = 8;
    pub const NOTIFICATION_CARD_PADDING: i8 = 10;
    pub const NOTIFICATION_CARD_GAP: f32 = 6.;
    pub const NOTIFICATION_ACTION_SIZE: f32 = 22.;
    pub const LOG_DURATION_HEIGHT: f32 = 18.;
    pub const LOG_DURATION_PADDING: f32 = 4.5;
    pub const LOG_DURATION_RADIUS: f32 = 4.;
    pub const LOG_DURATION_GAP: f32 = 5.;
    pub const LOG_SEVERITY_ICON: f32 = 11.;
    pub const LOG_SEVERITY_ICON_GAP: f32 = 3.;
    pub const LOG_SEVERITY_GROUP_GAP: f32 = 7.;
    // IdeaMenuUI normal density: 24 px + vertical selection outerInsets 1+1.
    pub const EDITOR_MENU_OUTER_X: i8 = 7;
    pub const EDITOR_MENU_OUTER_Y: i8 = 5;
    // IDEA RoundedWindow: PopupMenu.borderCornerRadius (логические пункты).
    pub const POPUP_CORNER_RADIUS: u8 = 8;
    pub const POPUP_SHADOW_BLUR: u8 = 10;
    pub const POPUP_SHADOW_ALPHA: u8 = 64;
    // DarculaMenuItemBorder и BegMenuItemUI: innerInsets 6, textIconGap 4.
    pub const EDITOR_MENU_ITEM_INNER_X: f32 = 6.;
    pub const EDITOR_MENU_ITEM_GAP: f32 = 4.;
    pub const EDITOR_MENU_ICON_X: f32 = 7.;
    pub const EDITOR_MENU_TEXT_INSET: f32 = EDITOR_MENU_ITEM_INNER_X + EDITOR_MENU_ITEM_GAP;
    pub const EDITOR_MENU_END_INSET: f32 = 6.;
    pub const EDITOR_MENU_SEPARATOR_HEIGHT: f32 = 9.;
    pub const EDITOR_MENU_SEPARATOR_INSET: f32 = 3.;
    pub const EDITOR_MENU_CURSOR_TOP: f32 = 7.;
    // В native Wayland дочерняя и родительская рамки перекрывают 1px.
    pub const EDITOR_MENU_SUBMENU_OVERLAP: f32 = -1.;
    pub const PROJECT_MENU_ROW_HEIGHT: f32 = 26.;
    pub const PROJECT_MENU_ICON_GUTTER: f32 = 18.;
    pub const PROJECT_MENU_COLUMN_GAP: f32 = 10.;
    pub const PROJECT_MENU_SELECTION_RADIUS: f32 = 4.;
    pub const PROJECT_PATH_PREVIEW_MAX_WIDTH: f32 = 500.;
    // Normal density Tree.border: 4,12,4,12; Tree.Selection.arc is a diameter.
    pub const TREE_VERTICAL_INSET: f32 = 4.;
    pub const PLUGINS_GROUP_SEPARATOR_HEIGHT: f32 = 9.;
    // True trailing space in generic scrollable data lists, clears overlay bars.
    pub const PANEL_BOTTOM_INSET: i8 = 12;
    pub const TREE_HORIZONTAL_INSET: f32 = 12.;
    pub const TREE_SELECTION_RADIUS: f32 = 4.;
    pub const TREE_SELECTION_TEXT_OVERHANG: f32 = 4.;
    pub const TREE_ICON_SIZE: f32 = 16.;
    // ClassicPainter: max(leftChildIndent=7, control width/2=8) + rightChildIndent=11.
    pub const TREE_INDENT: f32 = 19.;
    pub const TREE_RENDERER_PADDING: f32 = 2.;
    pub const TREE_ICON_TEXT_GAP: f32 = 2.;
    pub const TREE_RENDERER_TEXT_BORDER: f32 = 1.;
    pub const PROJECT_HEADER_LABEL_INSET: f32 = 12.;
    pub const PROJECT_HEADER_TOOLBAR_INSET: f32 = 8.;
    pub const PROJECT_HEADER_BUTTON_SIZE: f32 = 22.;
    // Бегунок MacScrollBarUI: 7 px заливки, без учёта едва видимого контура.
    pub const SCROLLBAR_WIDTH: f32 = 7.;
    pub const SCROLLBAR_EDGE_INSET: f32 = 2.;
    // MacScrollBarUI (Overlay, Linux Islands): full component and painted track.
    pub const TERMINAL_SCROLLBAR_HIT_WIDTH: f32 = 14.;
    pub const TERMINAL_SCROLLBAR_TRACK_WIDTH: f32 = 11.;
    // JBTabsImpl: полоса 5 px, нижний отступ бегунка 2 px до наведения.
    pub const TAB_SCROLLBAR_TOP_INSET: i8 = 2;
    pub const TAB_SCROLLBAR_TRACK_TOP: f32 = 2.;
    pub const TAB_SCROLLBAR_EDGE_INSET: f32 = 8.;
    pub const TAB_SCROLLBAR_IDLE_WIDTH: f32 = 3.;
    pub const TAB_SCROLLBAR_HOVER_WIDTH: f32 = 5.;
    // EditorTabLabel: 28 − (−6) − (−6) = 40, плюс верхний отступ ряда 1.
    pub const TAB_HEIGHT: f32 = 28.;
    pub const TAB_LABEL_PADDING_Y: f32 = 6.;
    pub const TAB_LABEL_HEIGHT: f32 = TAB_HEIGHT + 2. * TAB_LABEL_PADDING_Y;
    pub const TAB_HEADER_HEIGHT: f32 = TAB_LABEL_HEIGHT + TAB_SCROLLBAR_TOP_INSET as f32;
    pub const TAB_FIRST_OFFSET: f32 = 3.;
    pub const TAB_SPACING: f32 = -1.;
    pub const TAB_CARD_INSET: f32 = 4.;
    pub const TAB_CARD_RADIUS: f32 = 6.;
    pub const TAB_LABEL_INSET: f32 = 8.;
    pub const TAB_LABEL_CONTENT_LEFT: f32 = 4.;
    pub const TAB_LABEL_CONTENT_RIGHT: f32 = 2.;
    pub const TAB_ICON_SIZE: f32 = 16.;
    pub const TAB_ICON_TEXT_GAP: f32 = 4.;
    pub const BODY_SIZE: f32 = 13.;
    pub const SMALL_SIZE: f32 = 12.;
    pub const INSPECTION_HEIGHT: f32 = 26.;
    pub const INSPECTION_ICON: f32 = 16.;
    pub const INSPECTION_NAV: f32 = 20.;
    pub const INSPECTION_PADDING: f32 = 2.;
    pub const INSPECTION_COUNT_PADDING: f32 = 5.;
    pub const INSPECTION_COUNT_GAP: f32 = 1.;
    pub const INSPECTION_RADIUS: f32 = 4.;
    pub const INSPECTION_RIGHT: f32 = 2.;
    // IDEA IU-262: ceil((ascent 14 + descent 4) × spacing 1,2) для Mono NL 13.
    pub const EDITOR_LINE_HEIGHT: f32 = 22.;
    // IDEA registry editor.virtual.lines=5; additional full page is disabled.
    pub const EDITOR_BOTTOM_INSET: i8 = (5. * EDITOR_LINE_HEIGHT) as i8;
    // SearchReplaceWrapper/SearchTextArea, IU-262 normal density.
    pub const FIND_ROW_HEIGHT: f32 = 34.;
    pub const FIND_WRAPPER_INSET: f32 = 9.;
    pub const FIND_WRAPPER_VERTICAL_INSET: f32 = 5.;
    pub const FIND_WRAPPER_PAINT_INSET: f32 = 6.;
    pub const FIND_WRAPPER_RADIUS: f32 = 6.;
    pub const FIND_FIELD_INSET: f32 = 3.;
    pub const FIND_FIELD_RADIUS: f32 = 4.;
    pub const FIND_BUTTON_SIZE: f32 = 22.;
    pub const FIND_ICON_SIZE: f32 = 16.;
    pub const FIND_BUTTON_RADIUS: f32 = 4.;
    pub const TERMINAL_CAPTION_WIDTH: f32 = 100.;
    pub const PROBLEMS_CAPTION_WIDTH: f32 = 90.;
    pub const PROBLEMS_FILE_TEXT: f32 = 72.;
    pub const PROBLEMS_ROW_TEXT: f32 = 92.;
    pub const TERMINAL_HEADER_TRAILING: f32 = 48.;
    pub const TERMINAL_LINE_HEIGHT: f32 = 19.;
    // IU-262: editor.caret.width; масштаб задаёт egui.
    pub const EDITOR_CARET_WIDTH: f32 = 2.;
    // IU-262: штатная каретка без Full line height — ascent 14 + descent 4.
    pub const EDITOR_CARET_HEIGHT: f32 = 18.;
}
/// Markdown reading colors from IDEA Islands Dark and MarkdownDarcula.
#[derive(Clone, Copy)]
pub(crate) struct MarkdownPalette {
    pub text: u32,
    pub syntax: u32,
    pub link: u32,
    pub code: u32,
    pub quote: u32,
    pub highlight: u32,
    pub divider: u32,
}
