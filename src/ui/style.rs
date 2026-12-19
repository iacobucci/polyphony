const APP_CSS: &str = r#"
.player {
    background-color: var(--headerbar-bg-color);
}
.title-link {
    padding: 0;
    margin: 0;
    min-height: 0;
}
.player-thumbnail-box {
    min-width: 32px;
    min-height: 32px;
    border-radius: 6px;
}
.player-thumbnail-image {
    border-radius: 6px;
}
.buffbar {
    margin-bottom: -6px;
    min-height: 10px;
}
.buffbar trough {
    min-height: 4px;
    border-radius: 0;
}
.buffbar progress {
    min-height: 4px;
    border-radius: 0;
    background-color: var(--sidebar-fg-color);
    opacity: 0.45;
}
.seekbar {
    margin-top: -10px;
    min-height: 10px;
    padding: 0;
}
.seekbar trough {
    min-height: 4px;
    border-radius: 0;
}
.seekbar highlight {
    min-height: 4px;
    border-radius: 0;
}
.lyrics-text {
    font-size: 1.05em;
    line-height: 1.65;
}
"#;

pub fn install_global_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(APP_CSS);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}
