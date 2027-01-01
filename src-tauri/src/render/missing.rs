//! What FL Studio could not load in a project, as its "Problems loading the project" notice says.
//! The names there are painted, not window text, so `notice` reads them from a picture. This file
//! turns the words of that picture into names, and keeps them next to the audio of the render.
use super::*;

/// The plugins and the samples that are not in the audio of a render.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Missing {
    pub plugins: Vec<String>,
    pub samples: Vec<String>,
    /// How many more FL Studio reported and nobody could read.
    pub more: u32,
}

/// What FL Studio reported for the render in this private folder. None when it found everything.
pub(crate) fn of(attempt: &Path) -> Option<Missing> {
    let result = fs::read(attempt.join(PROCESS_RESULT)).unwrap_or_default();
    let result: serde_json::Value = serde_json::from_slice(&result).ok()?;
    (result["incomplete"] == true)
        .then(|| serde_json::from_value(result["missing"].clone()).unwrap_or_default())
}

/// The names in one sentence show this many of each kind.
const SHOWN: usize = 4;

impl Missing {
    fn named(&self) -> bool {
        !self.plugins.is_empty() || !self.samples.is_empty()
    }

    /// One or two sentences for the user. Never a name that nobody could read.
    pub(crate) fn sentence(&self) -> String {
        if !self.named() {
            return "FL Studio could not load a plugin or a sample of this project, and 1CE could not read which one. Open the project in FL Studio to see the name.".into();
        }
        let mut causes = Vec::new();
        if !self.plugins.is_empty() {
            causes.push(format!("could not open {}", list(&self.plugins)));
        }
        if !self.samples.is_empty() {
            causes.push(format!("did not find {}", list(&self.samples)));
        }
        let more = match self.more {
            0 => String::new(),
            1 => " It also reported 1 name that 1CE could not read.".into(),
            more => format!(" It also reported {more} names that 1CE could not read."),
        };
        format!("FL Studio {}.{more}", causes.join(" and "))
    }

    /// Adds what a second notice of the same render said.
    #[cfg(windows)]
    pub(super) fn add(&mut self, other: Self) {
        for (names, others) in [
            (&mut self.plugins, other.plugins),
            (&mut self.samples, other.samples),
        ] {
            names.extend(others);
            distinct(names);
        }
        self.more += other.more;
    }

    /// Replaces each name that came from the picture with the exact one in the project.
    pub(super) fn with_names(mut self, project: &crate::flp_metadata::Names) -> Self {
        // A file that is where the project says cannot be the one that FL Studio did not find.
        let samples: Vec<&str> = project
            .samples
            .iter()
            .filter(|path| !(Path::new(path).is_absolute() && Path::new(path).exists()))
            .filter_map(|path| path.rsplit(['\\', '/']).next())
            .collect();
        let plugins: Vec<&str> = project.plugins.iter().map(String::as_str).collect();
        for (names, known) in [(&mut self.plugins, plugins), (&mut self.samples, samples)] {
            for name in names.iter_mut() {
                if let Some(exact) = closest(name, &known) {
                    *name = exact.to_owned();
                }
            }
            distinct(names);
        }
        self
    }
}

fn distinct(names: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    names.retain(|name| seen.insert(name.to_lowercase()));
}

fn list(names: &[String]) -> String {
    let more = names.len().saturating_sub(SHOWN);
    let mut shown: Vec<String> = names.iter().take(SHOWN).cloned().collect();
    if more > 0 {
        shown.push(format!("{more} more"));
    }
    match shown.split_last() {
        Some((last, before)) if !before.is_empty() => format!("{} and {last}", before.join(", ")),
        _ => shown.concat(),
    }
}

/// A word in the picture of the notice, with its place in pixels.
#[derive(Clone, Debug)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) struct Word {
    pub(super) text: String,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) height: f32,
}

/// What one picture of the notice says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Reading {
    pub(super) missing: Missing,
    /// Every plugin and sample that the notice counts has a name.
    pub(super) whole: bool,
}

/// The text as a tired eye sees it: no case, no signs, and one form for the letters and digits
/// that a small picture mixes up.
fn blurred(text: &str) -> Vec<char> {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter_map(|c| match c {
            'o' | 'q' => Some('0'),
            'l' | 'i' | '|' => Some('1'),
            'b' => Some('8'),
            's' => Some('5'),
            'z' => Some('2'),
            c => c.is_alphanumeric().then_some(c),
        })
        .collect()
}

/// How many changes make `read` the start of `name`, and how many make it the whole of it.
fn changes(read: &[char], name: &[char]) -> (usize, usize) {
    let mut row: Vec<usize> = (0..=name.len()).collect();
    for (i, a) in read.iter().enumerate() {
        let mut before = row[0];
        row[0] = i + 1;
        for (j, b) in name.iter().enumerate() {
            let cost = before + usize::from(a != b);
            before = row[j + 1];
            row[j + 1] = cost.min(before + 1).min(row[j] + 1);
        }
    }
    let start = row.iter().copied().min().unwrap_or(0);
    (start, row[name.len()])
}

/// The one name that the text from the picture can be. A cut text counts as the start of a name.
/// None when two names fit as well.
fn closest<'a>(read: &str, names: &[&'a str]) -> Option<&'a str> {
    let read = blurred(read);
    let allowed = (read.len() * 7 / 20).max(1);
    let mut found: Vec<((bool, usize), &str)> = names
        .iter()
        .filter_map(|name| {
            let (start, whole) = changes(&read, &blurred(name));
            if whole <= allowed {
                Some(((false, whole), *name))
            } else {
                (read.len() >= 4 && start <= allowed).then_some(((true, start), *name))
            }
        })
        .collect();
    found.sort();
    found.dedup_by(|a, b| a.1.eq_ignore_ascii_case(b.1));
    match found[..] {
        [(_, name)] => Some(name),
        [(first, name), (second, _), ..] if first < second => Some(name),
        _ => None,
    }
}

/// The name of a plugin in the notice ends with its kind, as in "Name (VSTi)".
fn without_kind(name: &str) -> &str {
    match name.rfind('(') {
        Some(at) if at > 0 && blurred(&name[at..]).starts_with(&['v', '5', 't']) => &name[..at],
        _ => name,
    }
    .trim()
}

/// Reads the notice: two lines that count the plugins and the samples, then a list with a
/// "Plugins" part and a "Data" part. The names are in the first column of the list; the second
/// one says "Missing" or nothing.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn read(words: &[Word], width: f32) -> Reading {
    let mut heights: Vec<f32> = words.iter().map(|word| word.height).collect();
    heights.sort_by(f32::total_cmp);
    let Some(&height) = heights.get(heights.len() / 2) else {
        return Reading::default();
    };
    let middle = |word: &Word| word.y + word.height / 2.0;
    let mut words: Vec<&Word> = words.iter().collect();
    words.sort_by(|a, b| middle(a).total_cmp(&middle(b)));
    let mut lines: Vec<Vec<&Word>> = Vec::new();
    for word in words {
        match lines.last_mut() {
            Some(line) if middle(word) - middle(line[0]) < height * 0.7 => line.push(word),
            _ => lines.push(vec![word]),
        }
    }
    for line in &mut lines {
        line.sort_by(|a, b| a.x.total_cmp(&b.x));
    }
    let is = |word: &Word, text: &str| changes(&blurred(&word.text), &blurred(text)).1 <= 1;

    // Where the second column starts.
    let second = lines
        .iter()
        .flatten()
        .filter(|word| (0.35..0.55).contains(&(word.x / width)))
        .filter(|word| is(word, "Problem") || is(word, "Missing"))
        .map(|word| word.x)
        .min_by(f32::total_cmp);

    let (mut plugins, mut samples) = (Part::default(), Part::default());
    let mut left = None;
    let mut in_samples = false;
    for line in &lines {
        let first = line[0];
        if left.is_none() {
            if let Some(kind) = line.get(1).map(|word| blurred(&word.text)) {
                let count = blurred(&first.text).iter().collect::<String>().parse();
                let count = count.ok().filter(|count| (1..=999).contains(count));
                if kind.starts_with(&blurred("plugin")) {
                    plugins.count = count;
                } else if kind.starts_with(&blurred("sample")) {
                    samples.count = count;
                }
            }
        }
        let start = left.unwrap_or(first.x);
        let end = second.unwrap_or(start + width * 0.37) - height * 0.3;
        let name: Vec<&str> = line
            .iter()
            .filter(|word| word.x >= start - height && word.x < end)
            .map(|word| word.text.trim())
            .collect();
        let header = |text: &str| name.len() == 1 && !in_samples && is(first, text);
        if left.is_none() && header("Plugins") {
            left = Some(first.x);
        } else if header("Data") {
            (left, in_samples) = (Some(start), true);
        } else if left.is_some() && !name.is_empty() {
            let part = if in_samples {
                &mut samples
            } else {
                &mut plugins
            };
            part.rows.push(name.join(" "));
        }
    }
    let (plugin_names, plugins_left) = plugins.names();
    let (sample_names, samples_left) = samples.names();
    let missing = Missing {
        plugins: plugin_names,
        samples: sample_names,
        more: plugins_left + samples_left,
    };
    Reading {
        whole: missing.named() && missing.more == 0 && (plugins.counted() || samples.counted()),
        missing,
    }
}

/// One part of the list.
#[derive(Default)]
struct Part {
    count: Option<u32>,
    rows: Vec<String>,
}
impl Part {
    fn counted(&self) -> bool {
        self.count.is_some()
    }
    /// The names, and how many rows have none.
    fn names(&self) -> (Vec<String>, u32) {
        let limit = self.count.map_or(usize::MAX, |count| count as usize);
        let mut names: Vec<String> = self
            .rows
            .iter()
            .take(limit)
            .map(|name| without_kind(name).to_owned())
            .filter(|name| name.chars().filter(|c| c.is_alphanumeric()).count() >= 2)
            .collect();
        let left = self.count.unwrap_or(0).saturating_sub(names.len() as u32);
        distinct(&mut names);
        (names, left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flp_metadata::Names;

    /// A notice as Windows reads it: each word with its place, in a picture 691 pixels wide.
    fn notice(lines: &[(f32, &[(f32, &str)])]) -> Reading {
        let mut words = Vec::new();
        for (y, texts) in lines {
            for (x, text) in *texts {
                let mut x = *x;
                for (n, text) in text.split(' ').enumerate() {
                    // Small letters make a lower and shorter box.
                    let low = (n % 2) as f32 * 2.0;
                    words.push(Word {
                        text: text.into(),
                        x,
                        y: y + low,
                        height: 9.0 - low,
                    });
                    x += 6.0 * text.len() as f32 + 4.0;
                }
            }
        }
        // Windows does not give the lines of a table in order.
        words.reverse();
        read(&words, 691.0)
    }
    const BUTTONS: &[(f32, &str)] = &[
        (355.0, "Ok"),
        (440.0, "Missing plugins help"),
        (567.0, "Missing samples info"),
    ];
    const TITLE: &[(f32, &str)] = &[(6.0, "Problems loading the project"), (672.0, "x")];
    const INFO: &[(f32, &str)] = &[(
        75.0,
        "This is not a serious error, the project will continue to load normally",
    )];
    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn reads_the_plugins_and_the_samples_of_a_notice() {
        let reading = notice(&[
            (8.0, TITLE),
            (47.0, &[(76.0, "2 plugin(s) could not be opened")]),
            (
                70.0,
                &[(76.0, "2 sample(s) required by this project could not be located.")],
            ),
            (93.0, INFO),
            (121.0, &[(76.0, "Plugins"), (336.0, "Problem")]),
            (
                137.0,
                &[
                    (76.0, "Cloud Synth 1 (VSTi)"),
                    (336.0, "Missing"),
                    (496.0, "Find it on Google"),
                ],
            ),
            // A plugin that is installed and does not open has no text in the second column.
            (153.0, &[(76.0, "Clarity (VSTI)")]),
            (185.0, &[(76.0, "Data")]),
            (
                201.0,
                &[
                    (76.0, "KICK - LOUD @MAKER.wav"),
                    (336.0, "Missing sample"),
                    (496.0, "Locate sample"),
                ],
            ),
            (
                217.0,
                &[(76.0, "8e8 - DEEP"), (336.0, "Missing sample")],
            ),
            (285.0, BUTTONS),
        ]);
        assert!(reading.whole);
        assert_eq!(reading.missing.plugins, ["Cloud Synth 1", "Clarity"]);
        assert_eq!(
            reading.missing.samples,
            ["KICK - LOUD @MAKER.wav", "8e8 - DEEP"]
        );
        assert_eq!(reading.missing.more, 0);
    }

    #[test]
    fn a_row_without_a_name_is_counted_and_never_invented() {
        let reading = notice(&[
            (8.0, TITLE),
            (
                47.0,
                &[(77.0, "I sample(s) required by this project could not be located.")],
            ),
            (70.0, INFO),
            (98.0, &[(76.0, "Data")]),
            (114.0, &[(336.0, "Missing data"), (496.0, "Locate data")]),
            (254.0, BUTTONS),
        ]);
        assert!(!reading.whole);
        assert_eq!(
            reading.missing,
            Missing {
                more: 1,
                ..Missing::default()
            }
        );
        assert!(reading.missing.sentence().contains("could not read which one"));
        assert_eq!(read(&[], 691.0), Reading::default());
        // Another language, or a notice that is not drawn yet.
        assert_eq!(notice(&[(8.0, TITLE)]).missing, Missing::default());
    }

    #[test]
    fn the_project_gives_the_exact_names() {
        let here = tempfile::tempdir().unwrap();
        let found = here.path().join("SNARE - TIGHT @MAKER.wav");
        fs::write(&found, b"x").unwrap();
        let project = Names {
            plugins: names(&["Clarity", "Cloud Synth 1", "Fruity Limiter"]),
            samples: vec![
                "Z:\\packs\\gone\\808 - DEEP @MAKER.wav".into(),
                "%FLStudioFactoryData%\\Data\\KICK - LOUD @MAKER.wav".into(),
                "Z:\\packs\\gone\\SNARE - TAIL @MAKER.wav".into(),
                "Z:\\packs\\gone\\LOOP 1.wav".into(),
                "Z:\\packs\\gone\\LOOP 2.wav".into(),
                found.to_string_lossy().into_owned(),
            ],
        };
        let missing = Missing {
            plugins: names(&["C1arity", "Something Else"]),
            samples: names(&[
                "K1CK - L0UD @NAKER.wav",
                "8e8 - DEEP",
                "SURE - TA",
                "LOOP 2.wav",
                "LOOP",
            ]),
            more: 1,
        }
        .with_names(&project);
        assert_eq!(missing.plugins, ["Clarity", "Something Else"]);
        assert_eq!(
            missing.samples,
            [
                "KICK - LOUD @MAKER.wav",
                "808 - DEEP @MAKER.wav",
                "SNARE - TAIL @MAKER.wav",
                "LOOP 2.wav",
                // Two samples start like this, so it stays as the picture shows it.
                "LOOP",
            ]
        );
        assert_eq!(missing.more, 1);
    }

    #[test]
    fn the_sentence_names_what_is_missing() {
        let missing = Missing {
            plugins: names(&["Clarity"]),
            samples: names(&["a.wav", "b.wav", "c.wav", "d.wav", "e.wav", "f.wav"]),
            more: 2,
        };
        assert_eq!(
            missing.sentence(),
            "FL Studio could not open Clarity and did not find a.wav, b.wav, c.wav, d.wav and 2 more. It also reported 2 names that 1CE could not read."
        );
        let missing = Missing {
            samples: names(&["a.wav", "b.wav"]),
            ..Missing::default()
        };
        assert_eq!(
            missing.sentence(),
            "FL Studio did not find a.wav and b.wav."
        );
    }

    #[test]
    fn the_result_of_a_render_keeps_what_is_missing() {
        let attempt = tempfile::tempdir().unwrap();
        let says = |result: &str| {
            fs::write(attempt.path().join(PROCESS_RESULT), result).unwrap();
            of(attempt.path())
        };
        assert_eq!(of(attempt.path()), None);
        assert_eq!(says(r#"{"incomplete":false}"#), None);
        // From a version that did not read the names.
        assert_eq!(says(r#"{"incomplete":true}"#), Some(Missing::default()));
        let missing = says(r#"{"incomplete":true,"missing":{"plugins":["Clarity"],"samples":[],"more":0}}"#);
        assert_eq!(missing.unwrap().plugins, ["Clarity"]);
    }
}
