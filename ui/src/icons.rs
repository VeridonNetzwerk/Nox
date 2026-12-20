//! Inline SVG icon set (stroke 1.5, 18px, `currentColor`).
//! One function keeps the whole set tree-shakeable and cheap: the path data is
//! the only thing that varies, everything else is a constant.

use leptos::prelude::*;

const VIEWBOX: &str = "0 0 24 24";

// Intrinsic size. Without width/height an <svg> that only has a viewBox has no
// intrinsic dimensions and collapses to 0x0 in a WebView. These attributes are
// presentation attributes, so any CSS rule (e.g. popup.css' 22px popup icons,
// or `.icon { width: 18px; height: 18px }`) still overrides them.
const SIZE: &str = "18";

pub fn icon(name: &'static str) -> impl IntoView {
    let d: &'static str = match name {
        "plus" => "M12 5v14M5 12h14",
        "spark" => "M12 2.5v19M2.5 12h19M5.3 5.3l13.4 13.4M18.7 5.3 5.3 18.7M8.4 3.3l7.2 17.4M15.6 3.3 8.4 20.7M3.3 8.4l17.4 7.2M20.7 8.4 3.3 15.6",
        "search" => "M20.5 20.5 16.7 16.7M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14Z",
        "chat" => "M4 6a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H9l-5 4V6Z",
        "folder" => "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z",
        "box" => "M12 3l8.5 4.5v9L12 21l-8.5-4.5v-9L12 3Zm-8.5 4.5L12 12l8.5-4.5M12 12v9",
        "settings" => "M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2ZM12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6Z",
        "sidebar" => "M4 5h16v14H4zM9.5 5v14",
        "star" | "star-filled" => {
            "M12 3.5l2.6 5.3 5.9.9-4.3 4.1 1 5.8-5.2-2.8-5.2 2.8 1-5.8L3.5 9.7l5.9-.9L12 3.5Z"
        }
        "trash" => "M4 7h16M9.5 7V4.5h5V7M6.5 7l1 13h9l1-13M10.5 10.5v6M13.5 10.5v6",
        "edit" => "M4 20h4L20 8l-4-4L4 16v4Z",
        "copy" => "M9 9h10.5v10.5H9zM5 15V4h10.5",
        "check" => "M5 13l4.5 4.5L19 7",
        "retry" => "M20 12a8 8 0 1 1-2.3-5.7M20.5 4v4.5H16",
        "stop" => "M7 7h10v10H7z",
        "send" => "M12 20V5.5M6 11.5l6-6 6 6",
        "paperclip" => "M16.5 6.5 8.6 14.4a2.4 2.4 0 0 0 3.4 3.4l7.9-7.9a4.4 4.4 0 0 0-6.2-6.2L6.1 11.3a6.4 6.4 0 0 0 9 9",
        "x" => "M6 6l12 12M18 6 6 18",
        "chevron-left" => "M15 6l-6 6 6 6",
        "arrow-up" => "M12 19V5M6 11l6-6 6 6",
        "file" => "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8l-5-5ZM14 3v5h5",
        "terminal" => "M4 5h16a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1ZM7 10l3 2-3 2M12 15h5",
        "chevron-down" => "M6.5 9.5 12 15l5.5-5.5",
        "mic" => "M12 4a3 3 0 0 1 3 3v4a3 3 0 0 1-6 0V7a3 3 0 0 1 3-3ZM5.5 11a6.5 6.5 0 0 0 13 0M12 17.5V21",
        "mic-off" => "M15 7v1.5M9 8.5V7a3 3 0 0 1 5.2-2M5.5 11a6.5 6.5 0 0 0 11.4 4.3M12 17.5V21M4 4l16 16",
        "download" => "M12 4v11M7 10.5l5 5 5-5M5 20h14",
        "upload" => "M12 20V9M7 13.5l5-5 5 5M5 4h14",
        "sun" => "M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8ZM12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.2 5.2l1.4 1.4M17.4 17.4l1.4 1.4M18.8 5.2l-1.4 1.4M6.6 17.4l-1.4 1.4",
        "moon" => "M20.5 14.6A8.6 8.6 0 0 1 9.4 3.5 8.6 8.6 0 1 0 20.5 14.6Z",
        "more" => "M6.5 12h.01M12 12h.01M17.5 12h.01",
        "thinking" => "M12 3a6 6 0 0 1 3.5 10.9c-.4.3-.6.7-.6 1.1H9.1c0-.4-.2-.8-.6-1.1A6 6 0 0 1 12 3ZM9.5 18h5M10.5 21h3",
        "person" => "M12 4.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7ZM5.5 20a6.5 6.5 0 0 1 13 0",
        "gauge" => "M5 17a8 8 0 1 1 14 0M12 17l3.5-4.5",
        "palette" => "M12 3.5a8.5 8.5 0 0 0 0 17c1.4 0 2.5-1.1 2.5-2.5s1.1-2.5 2.5-2.5h1.2A2.3 2.3 0 0 0 20.5 12 8.5 8.5 0 0 0 12 3.5ZM9 8.5h.01M13 7h.01M16.5 10.5h.01M7.5 12.5h.01",
        "bulb" => "M12 3a6 6 0 0 1 3.5 10.9c-.4.3-.6.7-.6 1.1H9.1c0-.4-.2-.8-.6-1.1A6 6 0 0 1 12 3ZM9.5 17.5h5",
        "sliders" => "M4 7h16M4 12h16M4 17h16M9 5v4M15 10v4M10 15v4",
        "bell" => "M12 3.5a5.5 5.5 0 0 0-5.5 5.5c0 4-1.5 5.5-1.5 5.5h14c0 0-1.5-1.5-1.5-5.5A5.5 5.5 0 0 0 12 3.5ZM10 17.5a2 2 0 0 0 4 0",
        "shield" => "M12 3l8 3v5.5c0 5-4 8.2-8 9.5-4-1.3-8-4.5-8-9.5V6l8-3Z",
        "code" => "M9 8l-4 4 4 4M15 8l4 4-4 4",
        "monitor" => "M4 5h16v10H4zM12 15v4M8 19h8",
        _ => "",
    };

    view! {
        <svg
            class=(format!("icon icon--{name}"))
            viewBox=VIEWBOX
            width=SIZE
            height=SIZE
            fill="none"
            stroke="currentColor"
            stroke-width="1.5"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
            focusable="false"
        >
            <path d=d/>
        </svg>
    }
}

/// The Nox mark: crescent moon with a voice waveform (matches the app icon).
/// Filled crescent + stroked bars, both `currentColor`.
pub fn logo_mark() -> impl IntoView {
    view! {
        <svg class="logo-mark" viewBox="0 0 24 24" width="20" height="20" aria-hidden="true" focusable="false">
            <path fill="currentColor" d="M10.50 4.83A7.80 7.80 0 1 0 18.30 15.74A6.71 6.71 0 0 1 10.50 4.83Z"/>
            <g stroke="currentColor" stroke-width="0.74" stroke-linecap="round">
                <path d="M11.20 10.12V12.80M12.59 8.64V14.28M13.98 7.70V15.22M15.37 9.18V13.74M16.76 8.23V14.69M18.16 9.71V13.21"/>
            </g>
        </svg>
    }
}
