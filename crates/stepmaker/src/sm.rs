//! Writing `.sm` files.

use crate::charts::{Chart, Note};
use crate::tempo::Grid;
use std::fmt::Write;

/// The song details at the top of the file.
#[derive(Clone, Debug, Default)]
pub struct Header {
    pub title: String,
    pub artist: String,
    pub genre: String,
    /// File names, relative to the song's folder.
    pub music: String,
    pub banner: String,
    pub background: String,
    /// Where the song-select preview starts, in seconds.
    pub sample_start: f64,
}

pub fn write(header: &Header, grid: &Grid, beats: usize, charts: &[Chart]) -> String {
    let bpms: Vec<String> = grid.bpm_changes(beats).iter().map(|(b, v)| format!("{b:.3}={v:.6}")).collect();
    let fields = [
        ("TITLE", escape(&header.title)),
        ("ARTIST", escape(&header.artist)),
        ("GENRE", escape(&header.genre)),
        ("CREDIT", "stepmania-stepmaker".into()),
        ("BANNER", escape(&header.banner)),
        ("BACKGROUND", escape(&header.background)),
        ("MUSIC", escape(&header.music)),
        ("OFFSET", format!("{:.6}", -grid.time(0.0))),
        ("SAMPLESTART", format!("{:.3}", header.sample_start.max(0.0))),
        ("SAMPLELENGTH", "15.000".into()),
        ("SELECTABLE", "YES".into()),
        ("BPMS", bpms.join(",")),
        ("STOPS", String::new()),
    ];
    let mut out = String::new();
    for (key, value) in fields {
        let _ = writeln!(out, "#{key}:{value};");
    }
    for chart in charts {
        let _ = write!(
            out,
            "\n#NOTES:\n     dance-single:\n     stepmaker:\n     {}:\n     {}:\n     0,0,0,0,0:\n{}\n;\n",
            chart.difficulty.name(),
            chart.level,
            notes(chart)
        );
    }
    out
}

pub(crate) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' | '\r' => out.push(' '),
            '\\' | ':' | ';' | '#' => out.extend(['\\', c]),
            _ => out.push(c),
        }
    }
    out
}

fn notes(chart: &Chart) -> String {
    let per = 4 * chart.rows_per_beat;
    let measures = chart.rows.keys().next_back().map_or(1, |r| r / per + 1);
    let line = |r: usize| -> String {
        chart
            .rows
            .get(&r)
            .copied()
            .unwrap_or_default()
            .iter()
            .map(|n| match n {
                Note::None => '0',
                Note::Tap => '1',
                Note::HoldStart => '2',
                Note::HoldEnd => '3',
            })
            .collect()
    };
    (0..measures)
        .map(|m| {
            // StepMania wants 4, 8, 12, 16... rows; use the shortest that fits.
            let fits = |size: &usize| {
                per.is_multiple_of(*size)
                    && (0..per).all(|i| i % (per / size) == 0 || !chart.rows.contains_key(&(m * per + i)))
            };
            let size = [4, 8, 12, 16].into_iter().find(fits).unwrap_or(per);
            (0..size).map(|i| line(m * per + i * per / size)).collect::<Vec<_>>().join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n,\n")
}
