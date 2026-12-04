use unicode_segmentation::UnicodeSegmentation;

const MESSAGE_UNITS: usize = 144;
const TEMPLATE_UNITS: usize = 300;
const MAX_LINES: usize = 9;
const SEPARATOR: &str = " — ";

pub const DEFAULT_TEMPLATES: [&str; 3] = [
    "{title}\n{artist}",
    "Now playing: {title}",
    "Listening to {artist} · {title}",
];

fn blocked(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn single_line(text: &str) -> String {
    let mut output = String::new();
    let mut units = 0;
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() || blocked(ch) {
            space = !output.is_empty();
            continue;
        }
        if space {
            output.push(' ');
            units += 1;
            space = false;
        }
        output.push(ch);
        units += ch.len_utf16();
        // One extra visible scalar establishes overflow. No final caption can
        // reach this cutoff, even when the template repeats a very long field.
        if units > MESSAGE_UNITS {
            break;
        }
    }
    output
}

fn normalized_template(value: &str) -> Option<String> {
    if value.encode_utf16().take(TEMPLATE_UNITS + 1).count() > TEMPLATE_UNITS {
        return None;
    }
    let text = value
        .replace("\r\n", "\n")
        .replace(['\r', '\u{2028}', '\u{2029}'], "\n");
    if text.trim().is_empty()
        || text.split('\n').count() > MAX_LINES
        || text.chars().any(|ch| ch != '\n' && blocked(ch))
    {
        return None;
    }
    Some(text)
}

pub fn valid_template(value: &str) -> bool {
    normalized_template(value).is_some()
}

fn has_content(grapheme: &str) -> bool {
    grapheme.chars().any(|ch| !ch.is_whitespace())
}

fn trim_blank_graphemes(text: &str) -> Option<&str> {
    let mut graphemes = text.grapheme_indices(true);
    let (start, first) = graphemes.find(|(_, g)| has_content(g))?;
    let (last_start, last_grapheme) = graphemes
        .rfind(|(_, grapheme)| has_content(grapheme))
        .unwrap_or((start, first));
    Some(&text[start..last_start + last_grapheme.len()])
}

fn clipped(text: &str, units: usize) -> String {
    if text.encode_utf16().take(units + 1).count() <= units {
        return text.to_owned();
    }
    // Leave room for an ellipsis and omit whole whitespace graphemes before it.
    let mut left = units - 1;
    let mut end = 0;
    for (start, grapheme) in text.grapheme_indices(true) {
        let width = grapheme.encode_utf16().count();
        if width > left {
            break;
        }
        left -= width;
        if has_content(grapheme) {
            end = start + grapheme.len();
        }
    }
    format!("{}…", &text[..end])
}

fn clock(seconds: f64) -> String {
    let seconds = seconds.floor() as u64;
    let minutes = seconds / 60;
    if minutes >= 60 {
        format!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds % 60)
    } else {
        format!("{}:{:02}", minutes, seconds % 60)
    }
}

fn substitute(
    mut template: &str,
    title: &str,
    artist: &str,
    timeline: Option<(f64, f64)>,
) -> String {
    let mut text = String::new();
    let time = timeline.filter(|&(elapsed, duration)| {
        elapsed.is_finite() && duration.is_finite() && duration > 0.0
    });
    while let Some((literal, after_brace)) = template.split_once('{') {
        text.push_str(literal);
        if let Some(rest) = after_brace.strip_prefix("title}") {
            text.push_str(title);
            template = rest;
        } else if let Some(rest) = after_brace.strip_prefix("artist}") {
            text.push_str(artist);
            template = rest;
        } else if let Some(rest) = after_brace.strip_prefix("progress}") {
            text.push_str(&time.map_or_else(
                || "–:––".to_owned(),
                |(elapsed, duration)| clock(elapsed.clamp(0.0, duration)),
            ));
            template = rest;
        } else if let Some(rest) = after_brace.strip_prefix("duration}") {
            text.push_str(&time.map_or_else(|| "–:––".to_owned(), |(_, duration)| clock(duration)));
            template = rest;
        } else {
            text.push('{');
            template = after_brace;
        }
    }
    text.push_str(template);
    text
}

pub fn format_caption(
    title: &str,
    artist: &str,
    layout: &str,
    music_note: bool,
    template: &str,
    timeline: Option<(f64, f64)>,
) -> Option<String> {
    let title = single_line(title);
    if title.is_empty() {
        return None;
    }
    let artist = single_line(artist);
    let prefix = if music_note { "♪ " } else { "" };
    let room = MESSAGE_UNITS - prefix.encode_utf16().count();
    let body = match layout {
        "title" => clipped(&title, room),
        "title-artist" | "artist-title" if artist.is_empty() => clipped(&title, room),
        "title-artist" | "artist-title" => {
            // Preserve the original two-field budget, including its allowance for a long artist.
            let room = room - SEPARATOR.encode_utf16().count();
            let artist_units = artist
                .encode_utf16()
                .count()
                .min(48.max(room.saturating_sub(title.encode_utf16().count())));
            let title = clipped(&title, room - artist_units);
            let artist = clipped(&artist, artist_units);
            if layout == "artist-title" {
                format!("{artist}{SEPARATOR}{title}")
            } else {
                format!("{title}{SEPARATOR}{artist}")
            }
        }
        "custom-1" | "custom-2" | "custom-3" => {
            let template = normalized_template(template)?;
            let expanded = substitute(&template, &title, &artist, timeline);
            clipped(trim_blank_graphemes(&expanded)?, room)
        }
        _ => return None,
    };
    Some(format!("{prefix}{body}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format_caption(
        title: &str,
        artist: &str,
        layout: &str,
        note: bool,
        template: &str,
    ) -> Option<String> {
        super::format_caption(title, artist, layout, note, template, None)
    }

    #[test]
    fn progress_and_duration_use_real_bounded_time_and_preserve_literal_metadata() {
        let render = |time| {
            super::format_caption(
                "🎵 {duration}",
                "",
                "custom-1",
                false,
                "{title}\n{progress} / {duration}",
                time,
            )
            .unwrap()
        };
        assert_eq!(
            render(Some((65.99, 3750.1))),
            "🎵 {duration}\n1:05 / 1:02:30"
        );
        assert_eq!(render(Some((8000.0, 60.0))), "🎵 {duration}\n1:00 / 1:00");
        assert_eq!(render(Some((-5.0, 75.5))), "🎵 {duration}\n0:00 / 1:15");
        for time in [
            None,
            Some((0.0, 0.0)),
            Some((f64::NAN, 90.0)),
            Some((5.0, f64::INFINITY)),
        ] {
            assert_eq!(render(time), "🎵 {duration}\n–:–– / –:––");
        }
    }

    #[test]
    fn built_in_layouts_keep_clean_track_fields_and_toggle_the_note() {
        let title = " 星🌙\n\t空 ";
        let artist = " A\0 B \u{202e}C ";
        assert_eq!(
            format_caption(title, artist, "title-artist", true, "").as_deref(),
            Some("♪ 星🌙 空 — A B C")
        );
        assert_eq!(
            format_caption(title, artist, "artist-title", false, "").as_deref(),
            Some("A B C — 星🌙 空")
        );
        assert_eq!(
            format_caption(title, artist, "title", true, "").as_deref(),
            Some("♪ 星🌙 空")
        );
        for layout in ["title", "title-artist", "artist-title"] {
            assert_eq!(
                format_caption("Solo", "\u{061c}\u{200f}", layout, false, "").as_deref(),
                Some("Solo")
            );
        }
        assert_eq!(format_caption("Title", "Artist", "typo", true, ""), None);
    }

    #[test]
    fn clipping_preserves_extended_graphemes_and_the_original_artist_budget() {
        let family = "👩🏽‍💻";
        assert_eq!(clipped(&format!("A{family}BC"), 9), format!("A{family}…"));
        assert_eq!(clipped(&format!("A{family}BC"), 8), "A…");
        assert_eq!(clipped("a\u{0301}bc", 3), "a\u{0301}…");
        assert_eq!(clipped("🇯🇵 🇬🇧", 6), "🇯🇵…");
        let oversized = "x".repeat(200_000);
        assert_eq!(single_line(&oversized).len(), MESSAGE_UNITS + 1);
        assert_eq!(
            format_caption(&oversized, "", "custom-2", false, &"{title}".repeat(30)),
            Some(format!("{}…", "x".repeat(MESSAGE_UNITS - 1)))
        );
        let title = format!("{family}{}", "e\u{0301}".repeat(200));
        let artist = "🇬🇧".repeat(100);
        let both = format_caption(&title, &artist, "title-artist", true, "").unwrap();
        assert_eq!(
            both,
            format!(
                "♪ {family}{}… — {}…",
                "e\u{0301}".repeat(41),
                "🇬🇧".repeat(11)
            )
        );
        assert!(both.encode_utf16().count() <= MESSAGE_UNITS);
        let exact = "猫".repeat(142);
        assert_eq!(
            format_caption(&exact, "", "title", true, ""),
            Some(format!("♪ {exact}"))
        );
    }

    #[test]
    fn templates_replace_only_source_tokens_and_preserve_intervening_text() {
        let custom = "♬ {artist}/{title}{title}\r\n  {year} 🎶\n\nfin";
        for slot in ["custom-1", "custom-2", "custom-3"] {
            assert_eq!(
                format_caption("A{artist}", "{title} B", slot, true, custom).as_deref(),
                Some("♪ ♬ {title} B/A{artist}A{artist}\n  {year} 🎶\n\nfin")
            );
            assert_eq!(
                format_caption("Song", "", slot, false, "A literal message!").as_deref(),
                Some("A literal message!")
            );
            assert_eq!(format_caption("Song", "", slot, true, "\n{artist} "), None);
            assert_eq!(
                format_caption(" \r\u{2028}\0\u{200e}", "Artist", slot, true, "Hi"),
                None
            );
        }
        let prefix = "x".repeat(140);
        let template = format!("{prefix}{{title}}y");
        assert_eq!(
            format_caption("👩🏽‍💻", "", "custom-1", true, &template),
            Some(format!("♪ {prefix}…"))
        );
        // A grapheme can cross the boundary between a literal and a replacement.
        let template = format!("{}A{{title}}z", "x".repeat(142));
        assert_eq!(
            format_caption("\u{0301}", "", "custom-1", false, &template),
            Some(format!("{}…", "x".repeat(142)))
        );
        assert_eq!(
            format_caption("Track", "", "custom-3", false, "  \u{0301}  ").as_deref(),
            Some(" \u{0301}")
        );
    }

    #[test]
    fn templates_validate_storage_and_normalize_line_breaks_before_display() {
        for value in DEFAULT_TEMPLATES {
            assert!(valid_template(value));
        }
        for break_text in ["\r\n", "\n", "\r", "\u{2028}", "\u{2029}"] {
            let nine = ["💜"; 9].join(break_text);
            assert_eq!(
                format_caption("Track", "", "custom-2", false, &nine),
                Some(["💜"; 9].join("\n"))
            );
            assert!(!valid_template(&format!("{nine}{break_text}")));
        }
        let exact = "💜".repeat(150);
        assert!(valid_template(&exact));
        assert!(!valid_template(&format!("{exact}x")));
        for value in [
            "",
            "  \r\n ",
            "A\0B",
            "x\ty",
            "x\u{0085}y",
            "x\u{2067}y",
            "x\u{061c}",
            "x\u{200f}",
        ] {
            assert!(!valid_template(value));
            assert_eq!(
                format_caption("Song", "Band", "custom-1", false, value),
                None
            );
        }
    }
}
