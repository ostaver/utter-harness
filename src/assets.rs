use gpui::{App, AssetSource, SharedString};
use std::borrow::Cow;

pub const FONT_SANS: &str = "Inter";
pub const FONT_MONO: &str = "JetBrains Mono";

const UTTER_SWIRL_SVG: &[u8] = include_bytes!("../assets/system/utter-swirl.svg");
/// OSTAVER black-hole mark (single monochrome path, tinted via `text_color`).
const OSTAVER_BLACK_HOLE_SVG: &[u8] = include_bytes!("../assets/system/ostaver-black-hole.svg");

const FONT_INTER_400: &[u8] = include_bytes!("../assets/system/fonts/Inter-400.ttf");
const FONT_INTER_500: &[u8] = include_bytes!("../assets/system/fonts/Inter-500.ttf");
const FONT_INTER_600: &[u8] = include_bytes!("../assets/system/fonts/Inter-600.ttf");
const FONT_INTER_700: &[u8] = include_bytes!("../assets/system/fonts/Inter-700.ttf");
const FONT_INTER_800: &[u8] = include_bytes!("../assets/system/fonts/Inter-800.ttf");

const FONT_MONO_400: &[u8] = include_bytes!("../assets/system/fonts/JetBrainsMono-400.ttf");
const FONT_MONO_500: &[u8] = include_bytes!("../assets/system/fonts/JetBrainsMono-500.ttf");
const FONT_MONO_600: &[u8] = include_bytes!("../assets/system/fonts/JetBrainsMono-600.ttf");
const FONT_MONO_700: &[u8] = include_bytes!("../assets/system/fonts/JetBrainsMono-700.ttf");

pub fn register_bundled_fonts(cx: &mut App) -> anyhow::Result<()> {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(FONT_INTER_400),
        Cow::Borrowed(FONT_INTER_500),
        Cow::Borrowed(FONT_INTER_600),
        Cow::Borrowed(FONT_INTER_700),
        Cow::Borrowed(FONT_INTER_800),
        Cow::Borrowed(FONT_MONO_400),
        Cow::Borrowed(FONT_MONO_500),
        Cow::Borrowed(FONT_MONO_600),
        Cow::Borrowed(FONT_MONO_700),
    ];
    cx.text_system().add_fonts(fonts)?;
    Ok(())
}

fn wrap_icon(body: &str, stroke_width: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="{stroke_width}" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"#
    )
}

/// Exact 7-letter OSTAVER wordmark SVG path data from `OstaverWordmark.astro`.
pub const OSTAVER_LETTERS: [&str; 7] = [
    "M0.231 0.247H62.098V138.497L35.416 158.503L8.737 138.489V16.544Z M27.369 18.753H43.467V129.536L35.374 135.724L27.369 129.748Z",
    "M146.329 0.247V36.242L132.752 18.502H111.6V36.75L146.329 59.259V138.485L119.634 158.503L92.969 138.501V117.99L111.6 103.252V129.178L119.597 135.031L127.467 129.254V70.247L92.969 47.247V14.022L84.463 0.247Z",
    "M208.561 158.503L189.929 147.997V18.753H177.715L166.716 0.247H231.107L220.728 18.753H208.561Z",
    "M272.522 101.251V158.512L253.886 146.996V16.744L244.904 0.247H306.098V146.247L287.004 158.506V101.251Z M272.522 82.498V18.251H287.004V82.498Z",
    "M388.871 0.247V113.247L335.506 158.501V14.762L326.769 0.247H354.137V118.732L370.467 104.518V0.247Z",
    "M471.256 42.498L458.138 62.251H439.059V128.485L447.128 134.788L455.153 128.185V101.744L473.792 118.006V138.504L447.102 158.498L420.427 138.496V17.746L411.911 0.247H476.328L465.949 18.753H439.059V42.498Z",
    "M524.208 158.505L505.576 146.25V16.514L495.914 0.247H558.941V51.26L548.536 61H558.941V146.239L540.537 158.504V78.251H531.801L524.208 85.448Z M540.537 18.251V43.007L524.208 59.468V18.251Z",
];

fn ostaver_letter_svg(index: usize, compact: bool) -> Option<String> {
    let d = *OSTAVER_LETTERS.get(index)?;
    let view_box = if compact {
        "16 14 584 124"
    } else {
        "16 14 584 196"
    };
    let transform = if compact {
        "translate(27 30) scale(1 0.6)"
    } else {
        "translate(27 38)"
    };
    Some(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view_box}"><g transform="{transform}" fill="black" fill-rule="evenodd"><path d="{d}" /></g></svg>"#
    ))
}

pub(crate) fn has_icon(name: &str) -> bool {
    icon_parts(name).is_some()
}

fn filled_brand_svg(name: &str) -> Option<&'static str> {
    Some(match name {
        // Canonical OpenAI / ChatGPT hexagonal blossom knot (monochrome, tinted via text_color).
        "provider-openai" => concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="black">"#,
            r#"<path d="M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z"/>"#,
            r#"</svg>"#,
        ),
        // Anthropic / Claude starburst mark.
        "provider-claude" => concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2.1" stroke-linecap="round">"#,
            r#"<path d="M12 2.5v6.2M12 15.3v6.2M2.5 12h6.2M15.3 12h6.2M4.8 5.6l4.6 4.1M14.6 14.3l4.6 4.1M19.2 5.6l-4.6 4.1M9.4 14.3l-4.6 4.1M7.7 3.5l2.7 5.4M13.6 15.1l2.7 5.4M16.3 3.5l-2.7 5.4M10.4 15.1l-2.7 5.4"/>"#,
            r#"</svg>"#,
        ),
        // Google Gemini 4-point sparkle.
        "provider-gemini" => concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="black">"#,
            r#"<path d="M12 2C12.6 8.2 15.8 11.4 22 12C15.8 12.6 12.6 15.8 12 22C11.4 15.8 8.2 12.6 2 12C8.2 11.4 11.4 8.2 12 2Z"/>"#,
            r#"</svg>"#,
        ),
        _ => return None,
    })
}

fn icon_svg(name: &str) -> Option<String> {
    if let Some(svg) = filled_brand_svg(name) {
        return Some(svg.to_owned());
    }
    let (body, sw) = icon_parts(name)?;
    Some(wrap_icon(body, sw))
}

fn icon_parts(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "menu" => (r#"<path d="M4 6h16M4 12h16M4 18h16"/>"#, "2.5"),
        "close" => (r#"<path d="M6 6 18 18M18 6 6 18"/>"#, "2.6"),
        "sidebar-open" => (
            r#"<rect x="3.5" y="4" width="17" height="16" rx="3.5"/><path d="M8 8v8"/>"#,
            "2.3",
        ),
        "sidebar-collapsed" => (
            r#"<rect x="3.5" y="4" width="17" height="16" rx="3.5"/><path d="M14.5 8v8"/>"#,
            "2.3",
        ),
        "plus" => (r#"<path d="M12 5v14M5 12h14"/>"#, "2.6"),
        "search" => (
            r#"<circle cx="11" cy="11" r="7"/><path d="m16.5 16.5 4 4"/>"#,
            "2.4",
        ),
        "sun" => (
            r#"<circle cx="12" cy="12" r="4.5"/><path d="M12 2v2.2M12 19.8V22M2 12h2.2M19.8 12H22M4.9 4.9l1.6 1.6M17.5 17.5l1.6 1.6M19.1 4.9l-1.6 1.6M6.5 17.5l-1.6 1.6"/>"#,
            "2.5",
        ),
        "moon" => (
            r#"<path d="M20.5 14.2A8.5 8.5 0 0 1 9.8 3.5a8.5 8.5 0 1 0 10.7 10.7Z"/>"#,
            "2.5",
        ),
        "download" => (r#"<path d="M12 3v12M7 10l5 5 5-5M5 20h14"/>"#, "2.5"),
        "eye" => (
            r#"<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12Z"/><circle cx="12" cy="12" r="3"/>"#,
            "2.5",
        ),
        "maximize" => (
            r#"<path d="M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5"/>"#,
            "2.5",
        ),
        "settings" => (
            r#"<circle cx="12" cy="12" r="3.2"/><path d="M19.4 15a1.7 1.7 0 0 0 .34 1.87l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.7 1.7 0 0 0-1.87-.34 1.7 1.7 0 0 0-1.03 1.56V21a2 2 0 1 1-4 0v-.09A1.7 1.7 0 0 0 8.98 19.4a1.7 1.7 0 0 0-1.87.34l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.7 1.7 0 0 0 4.6 15a1.7 1.7 0 0 0-1.56-1.03H3a2 2 0 1 1 0-4h.09A1.7 1.7 0 0 0 4.6 8.98a1.7 1.7 0 0 0-.34-1.87l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.7 1.7 0 0 0 8.98 4.6 1.7 1.7 0 0 0 10 3.04V3a2 2 0 1 1 4 0v.09a1.7 1.7 0 0 0 1.03 1.56 1.7 1.7 0 0 0 1.87-.34l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.7 1.7 0 0 0 19.4 8.98 1.7 1.7 0 0 0 20.96 10H21a2 2 0 1 1 0 4h-.09A1.7 1.7 0 0 0 19.4 15Z"/>"#,
            "2.3",
        ),
        "settings-active" => (
            r#"<circle cx="12" cy="12" r="2.5"/><path d="M4 6h5M13 6h7M4 12h5.5M14.5 12h5.5M4 18h10M18 18h2M9 4v4M14 16v4"/>"#,
            "2.5",
        ),
        "chevron-down" => (r#"<path d="m6 9 6 6 6-6"/>"#, "2.6"),
        "chevron-up" => (r#"<path d="m6 15 6-6 6 6"/>"#, "2.6"),
        "chevron-right" => (r#"<path d="m9 6 6 6-6 6"/>"#, "2.6"),
        "chevron-left" => (r#"<path d="m15 6-6 6 6 6"/>"#, "2.6"),
        "arrow-right" => (r#"<path d="M5 12h14M13 6l6 6-6 6"/>"#, "2.6"),
        "arrow-down" => (r#"<path d="M12 5v14M6 13l6 6 6-6"/>"#, "2.6"),
        "send-arrow" => (r#"<path d="M12 19V5M6 11l6-6 6 6"/>"#, "2.6"),
        "stop-square" => (
            r#"<rect x="6" y="6" width="12" height="12" rx="2"/>"#,
            "2.6",
        ),
        "paperclip" => (
            r#"<path d="M20.5 11.5 12 20a5.5 5.5 0 0 1-7.8-7.8l8.5-8.5a4 4 0 0 1 5.7 5.7l-8.5 8.5a2.5 2.5 0 0 1-3.5-3.5l7.8-7.8"/>"#,
            "2.5",
        ),
        "file-text" => (
            r#"<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8Z"/><path d="M14 3v5h5M8.5 13h7M8.5 17h7"/>"#,
            "2.2",
        ),
        "file-md" => (
            r#"<path d="M3 17V7l4.5 5.2L12 7v10M18 7v10m0 0-3-3m3 3 3-3"/>"#,
            "2.3",
        ),
        "file-code" => (
            r#"<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8Z"/><path d="M14 3v5h5m-9 5-2 2 2 2m4-4 2 2-2 2"/>"#,
            "2.1",
        ),
        "circle" => (r#"<circle cx="12" cy="12" r="8.5"/>"#, "2.1"),
        "circle-check" => (
            r#"<circle cx="12" cy="12" r="8.5"/><path d="m8.5 12.2 2.4 2.4 4.8-5.1"/>"#,
            "2.1",
        ),
        "atom" => (
            r#"<circle cx="12" cy="12" r="2"/><ellipse cx="12" cy="12" rx="9" ry="3.7" transform="rotate(45 12 12)"/><ellipse cx="12" cy="12" rx="9" ry="3.7" transform="rotate(-45 12 12)"/>"#,
            "2.2",
        ),
        "globe" => (
            r#"<circle cx="12" cy="12" r="9"/><path d="M3.6 9h16.8M3.6 15h16.8"/><ellipse cx="12" cy="12" rx="4.2" ry="9"/>"#,
            "2.2",
        ),
        "bolt" => (
            r#"<path d="M13 2 4.5 13.5h6.5L10 22l9.5-11.5H13V2Z"/>"#,
            "2.5",
        ),
        "sparkles" => (
            r#"<path d="M12 2.5Q12.7 11.3 21.5 12Q12.7 12.7 12 21.5Q11.3 12.7 2.5 12Q11.3 11.3 12 2.5Z"/>"#,
            "2.5",
        ),
        "code" => (r#"<path d="m8 8-4 4 4 4M16 8l4 4-4 4"/>"#, "2.5"),
        "mail" => (
            r#"<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m3.5 7 8.5 6 8.5-6"/>"#,
            "2.5",
        ),
        "bulb" => (
            r#"<path d="M9.5 18.5h5M10.5 21.5h3M12 5.2a5.2 5.2 0 0 0-3.1 9.4c.4.3.6.8.6 1.3v.3h5v-.3c0-.5.2-1 .6-1.3A5.2 5.2 0 0 0 12 5.2Z"/>"#,
            "2.5",
        ),
        "chat-bubble" => (
            r#"<path d="M20 12a8 8 0 0 1-8 8H5l-1-3.6A8 8 0 1 1 20 12Z"/>"#,
            "2.5",
        ),
        "copy" => (
            r#"<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M15 5.5A2.5 2.5 0 0 0 12.5 3h-6A3.5 3.5 0 0 0 3 6.5v6A2.5 2.5 0 0 0 5.5 15"/>"#,
            "2.5",
        ),
        "check" => (r#"<path d="m5 12.5 4.5 4.5L19 7"/>"#, "2.6"),
        "regenerate" => (r#"<path d="M20 11a8 8 0 1 0-2.3 6.2M20 5v6h-6"/>"#, "2.5"),
        "edit" => (
            r#"<path d="M4 20h4l10-10a2.8 2.8 0 0 0-4-4L4 16v4Z"/><path d="m13.5 6.5 4 4"/>"#,
            "2.5",
        ),
        "trash" => (
            r#"<path d="M4 7h16M10 11v6M14 11v6M6 7l1 12a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-12M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2"/>"#,
            "2.5",
        ),
        "brain" => (
            r#"<path d="M12 5.5a3 3 0 0 0-5.7 1.3A3 3 0 0 0 4.5 12a3 3 0 0 0 1.4 4.6A3 3 0 0 0 12 18.5V5.5ZM12 5.5a3 3 0 0 1 5.7 1.3 3 3 0 0 1 1.8 5.2 3 3 0 0 1-1.4 4.6A3 3 0 0 1 12 18.5"/>"#,
            "2.4",
        ),
        "external-link" => (
            r#"<path d="M14 5h5v5M10 14 19 5M18 13v5a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h5"/>"#,
            "2.5",
        ),
        "slash" => (
            r#"<rect x="3.5" y="3.5" width="17" height="17" rx="3"/><path d="m14.2 8-4.4 8"/>"#,
            "2.5",
        ),
        "book" => (
            r#"<path d="M4 5.5A2.5 2.5 0 0 1 6.5 3H12v16H6.5A2.5 2.5 0 0 0 4 21V5.5Z"/><path d="M20 5.5A2.5 2.5 0 0 0 17.5 3H12v16h5.5a2.5 2.5 0 0 1 2.5 2V5.5Z"/>"#,
            "2.5",
        ),
        "book-open" => (
            r#"<path d="M3 6a2.5 2.5 0 0 1 2.5-2.5H12v15.5H5.5A2.5 2.5 0 0 0 3 21V6Z"/><path d="M21 6a2.5 2.5 0 0 0-2.5-2.5H12v15.5h6.5A2.5 2.5 0 0 1 21 21V6Z"/>"#,
            "2.5",
        ),
        "compact" => (
            r#"<path d="M4 12h16M12 4v5m0 0-3-3m3 3 3-3M12 20v-5m0 0-3 3m3-3 3 3"/>"#,
            "2.5",
        ),
        "palette" => (
            r#"<path d="M12 3a9 9 0 0 0 0 18h1.2a2.3 2.3 0 0 0 0-4.6H12.5a2 2 0 0 1 0-4h4.2A4.3 4.3 0 0 0 21 8.1C21 5.1 17 3 12 3Z"/><circle cx="8" cy="10.5" r="1"/><circle cx="11" cy="7.2" r="1"/><circle cx="15.5" cy="7.8" r="1"/>"#,
            "2.3",
        ),
        "keyboard" => (
            r#"<rect x="2.5" y="5.5" width="19" height="13" rx="2.5"/><path d="M6.5 9.5h.01M10 9.5h.01M13.5 9.5h.01M17 9.5h.01M6.5 13h.01M17 13h.01M9.5 14.5h5"/>"#,
            "2.3",
        ),
        "lock" => (
            r#"<rect x="4.5" y="10" width="15" height="11" rx="2"/><path d="M8 10V7a4 4 0 0 1 8 0v3m-4 5v1.5"/>"#,
            "2.3",
        ),
        "shield-alert" => (
            r#"<path d="M12 3 5 6v5.5c0 4.6 3 8.1 7 9.5 4-1.4 7-4.9 7-9.5V6l-7-3Zm0 5v4m0 3v.1"/>"#,
            "2.3",
        ),
        "info" => (
            r#"<circle cx="12" cy="12" r="9"/><path d="M12 11v5m0-9v.1"/>"#,
            "2.3",
        ),
        "shield" => (
            r#"<path d="M12 3 5 6v5.5c0 4.6 3 8.1 7 9.5 4-1.4 7-4.9 7-9.5V6l-7-3Z"/>"#,
            "2.4",
        ),
        "chart" => (r#"<path d="M4 19h16M7 16v-5M12 16V8M17 16v-8"/>"#, "2.5"),
        "database" => (
            r#"<ellipse cx="12" cy="6" rx="7.5" ry="3"/><path d="M4.5 6v12c0 1.66 3.36 3 7.5 3s7.5-1.34 7.5-3V6"/><path d="M4.5 12c0 1.66 3.36 3 7.5 3s7.5-1.34 7.5-3"/>"#,
            "2.3",
        ),
        "folder" => (
            r#"<path d="M3.5 7.5A2.5 2.5 0 0 1 6 5h3.5l2 2.5H18a2.5 2.5 0 0 1 2.5 2.5v7A2.5 2.5 0 0 1 18 19.5H6A2.5 2.5 0 0 1 3.5 17V7.5Z"/>"#,
            "2.3",
        ),
        "folder-plus" => (
            r#"<path d="M3.5 7.5A2.5 2.5 0 0 1 6 5h3.5l2 2.5H18a2.5 2.5 0 0 1 2.5 2.5v7A2.5 2.5 0 0 1 18 19.5H6A2.5 2.5 0 0 1 3.5 17V7.5Z"/><path d="M12 11v5M9.5 13.5h5"/>"#,
            "2.3",
        ),
        "git-branch" => (
            r#"<circle cx="7" cy="6" r="2.5"/><circle cx="17" cy="8" r="2.5"/><circle cx="7" cy="18" r="2.5"/><path d="M7 8.5v7M17 10.5c0 4-3 5-10 5"/>"#,
            "2.3",
        ),
        "tag" => (
            r#"<path d="M12.6 3.5H6a2.5 2.5 0 0 0-2.5 2.5v6.6a2 2 0 0 0 .58 1.42l6.4 6.4a2 2 0 0 0 2.84 0l6.1-6.1a2 2 0 0 0 0-2.84l-6.4-6.4A2 2 0 0 0 12.6 3.5Z"/><circle cx="8" cy="8" r="1.2"/>"#,
            "2.3",
        ),
        "command" => (
            r#"<path d="M18 3a3 3 0 0 0-3 3v12a3 3 0 0 0 3 3 3 3 0 0 0 3-3 3 3 0 0 0-3-3H6a3 3 0 0 0-3 3 3 3 0 0 0 3 3 3 3 0 0 0 3-3V6a3 3 0 0 0-3-3 3 3 0 0 0-3 3 3 3 0 0 0 3 3h12a3 3 0 0 0 3-3 3 3 0 0 0-3-3Z"/>"#,
            "2.2",
        ),
        "pin" => (
            r#"<path d="M12 17v5M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16h14v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/>"#,
            "2.3",
        ),
        "pin-off" => (
            r#"<path d="M12 17v5M15 9.34V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H7.89M2 2l20 20M9 9v1.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16h11"/>"#,
            "2.3",
        ),
        "terminal" => (
            r#"<rect x="3" y="4.5" width="18" height="15" rx="2.5"/><path d="m7.5 10 3 2.5-3 2.5M12.5 15h4"/>"#,
            "2.3",
        ),
        "key" => (
            r#"<circle cx="8" cy="15" r="4"/><path d="m11 12 8.5-8.5M16 7l2.5 2.5M18.5 4.5 21 7"/>"#,
            "2.4",
        ),
        "monitor" => (
            r#"<rect x="3" y="4" width="18" height="12.5" rx="2"/><path d="M8.5 20h7M12 16.5V20"/>"#,
            "2.3",
        ),
        // Bold rounded window caption glyphs rendered at 13.5px in the titlebar.
        "win-min" => (r#"<path d="M4 12h16"/>"#, "2.8"),
        "win-max" => (
            r#"<rect x="4" y="4" width="16" height="16" rx="3"/>"#,
            "2.8",
        ),
        "win-restore" => (
            r#"<rect x="3.5" y="7.5" width="13" height="13" rx="2.8"/><path d="M7.5 7.5V5.5a2.5 2.5 0 0 1 2.5-2.5h8.5a2.5 2.5 0 0 1 2.5 2.5V14a2.5 2.5 0 0 1-2.5 2.5h-2"/>"#,
            "2.7",
        ),
        "win-close" => (r#"<path d="M5 5 19 19M19 5 5 19"/>"#, "2.8"),
        _ => return None,
    })
}

pub struct UtterAssets;

impl AssetSource for UtterAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if path == "ostaver-black-hole.svg" {
            return Ok(Some(Cow::Borrowed(OSTAVER_BLACK_HOLE_SVG)));
        }
        if path == "utter-swirl.svg" {
            return Ok(Some(Cow::Borrowed(UTTER_SWIRL_SVG)));
        }
        if let Some(rest) = path.strip_prefix("ostaver-letter-")
            && let Some(idx_str) = rest.strip_suffix(".svg")
            && let Ok(idx) = idx_str.parse::<usize>()
            && let Some(svg) = ostaver_letter_svg(idx, false)
        {
            return Ok(Some(Cow::Owned(svg.into_bytes())));
        }
        if let Some(rest) = path.strip_prefix("icons/")
            && let Some(name) = rest.strip_suffix(".svg")
            && let Some(svg) = icon_svg(name)
        {
            return Ok(Some(Cow::Owned(svg.into_bytes())));
        }
        Ok(None)
    }

    fn list(&self, _path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
