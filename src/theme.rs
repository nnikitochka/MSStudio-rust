//! Presentation tokens. Changing the palette doesn't change layout or workspace state.

pub(crate) struct Palette {
    pub window: u32,
    pub island: u32,
    pub alternate: u32,
    pub border: u32,
    pub outline: u32,
    pub primary: u32,
    pub muted: u32,
    pub secondary: u32,
    pub icon: u32,
    pub selection: u32,
    pub hover: u32,
    pub tab: u32,
    pub tab_border: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub danger: u32,
    pub success: u32,
    pub warning: u32,
    pub language: u32,
    pub editor: EditorPalette,
}

pub(crate) struct EditorPalette {
    pub text: u32,
    pub gutter: u32,
    pub current_line: u32,
    pub keyword: u32,
    pub string: u32,
    pub number: u32,
    pub comment: u32,
    pub function: u32,
}

pub(crate) const ISLAND_DARK: Palette = Palette {
    window: 0x26282c,
    island: 0x191a1c,
    alternate: 0x212326,
    border: 0x26282c,
    outline: 0x33353b,
    primary: 0xd1d3d9,
    muted: 0x9fa2a8,
    secondary: 0x73767c,
    icon: 0xc3c5cb,
    selection: 0x2a4371,
    hover: 0x303238,
    tab: 0x233558,
    tab_border: 0x2e4d89,
    accent: 0x3871e1,
    on_accent: 0xffffff,
    danger: 0xa63640,
    success: 0x73bd79,
    warning: 0xe7b570,
    language: 0xa78cea,
    editor: EditorPalette {
        text: 0xbcbec4,
        gutter: 0x4b5059,
        current_line: 0x1f2024,
        keyword: 0xcf8e6d,
        string: 0x6aab73,
        number: 0x2aacb8,
        comment: 0x7a7e85,
        function: 0x56a8f5,
    },
};

pub(crate) mod metrics {
    pub const ISLAND_RADIUS: f32 = 10.;
    pub const CONTROL_RADIUS: f32 = 6.;
    pub const ISLAND_GAP: f32 = 6.;
    pub const HEADER_HEIGHT: f32 = 40.;
    pub const PANE_HEADER_HEIGHT: f32 = 41.;
    pub const STATUS_HEIGHT: f32 = 27.;
    pub const RAIL_WIDTH: f32 = 43.;
    pub const RAIL_BUTTON_WIDTH: f32 = 37.;
    pub const RAIL_BUTTON_HEIGHT: f32 = 40.;
    pub const TOOLBAR_BUTTON_SIZE: f32 = 30.;
    pub const TREE_ROW_HEIGHT: f32 = 24.;
    pub const TAB_HEIGHT: f32 = 28.;
    pub const TERMINAL_HEIGHT: f32 = 162.;
    pub const BODY_SIZE: f32 = 13.;
    pub const SMALL_SIZE: f32 = 12.;
    pub const EDITOR_LINE_HEIGHT: f32 = 19.;
}
