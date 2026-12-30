use crate::{
    files::{clock, stamp},
    speech::Phrase,
};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Format {
    #[default]
    Text,
    Srt,
    Vtt,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Text => "txt",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
        }
    }
}

pub fn render<'a>(
    rows: impl IntoIterator<Item = &'a Phrase>,
    format: Format,
    timestamps: bool,
) -> String {
    let mut output = String::new();
    if format == Format::Vtt {
        output.push_str("WEBVTT\r\n\r\n");
    }
    for (i, p) in rows.into_iter().enumerate() {
        let text = p.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if format == Format::Text {
            if timestamps {
                let _ = write!(output, "[{}] ", clock(p.start));
            }
            output.push_str(&text);
            output.push_str("\r\n");
        } else {
            let comma = format == Format::Srt;
            if comma {
                let _ = write!(output, "{}\r\n", i + 1);
            }
            let sep = if comma { ',' } else { '.' };
            let _ = write!(
                output,
                "{} --> {}\r\n",
                stamp(p.start, sep),
                stamp(p.end, sep)
            );
            if comma {
                output.push_str(&text);
            } else {
                output.push_str(
                    &text
                        .replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;"),
                );
            }
            output.push_str("\r\n\r\n");
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exporting_a_filtered_phrase_retains_timing_and_unicode() {
        let rows = [Phrase {
            start: 3_661_234,
            end: 3_662_555,
            text: "café <3 & tea".into(),
        }];
        assert_eq!(
            render(&rows, Format::Text, true),
            "[01:01:01] café <3 & tea\r\n"
        );
        assert_eq!(
            render(&rows, Format::Srt, false),
            "1\r\n01:01:01,234 --> 01:01:02,555\r\ncafé <3 & tea\r\n\r\n"
        );
        assert!(
            render(&rows, Format::Vtt, true)
                .contains("01:01:01.234 --> 01:01:02.555\r\ncafé &lt;3 &amp; tea")
        );
    }
}
