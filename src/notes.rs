//! Builds one searchable web page from an extracted Apple Notes folder.

use std::{
    collections::HashMap,
    fmt::Write as _,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;
use rusqlite::{Connection, OpenFlags, Row};

use crate::{
    proto::Message,
    richtext::{escape, safe_link, table_to_html, to_html},
};

const MARKER: &str = "<!-- made by iphone-backup -->";
const TABLE: &str = "ZICCLOUDSYNCINGOBJECT";

struct Attachment {
    pk: i64,
    id: String,
    kind: String,
    parent: Option<i64>,
    media_id: Option<String>,
    file_name: Option<String>,
    title: Option<String>,
    url: Option<String>,
    alt: Option<String>,
    data: Option<Vec<u8>>,
}

#[derive(Default)]
struct Stats {
    missing: usize,
    simplified: usize,
}

struct Library {
    root: PathBuf,
    /// Files under each `<uuid>...` file or folder, by that ID.
    files: HashMap<String, Vec<PathBuf>>,
    attachments: Vec<Attachment>,
    by_id: HashMap<String, usize>,
}

pub fn build(root: &Path) -> Result<()> {
    let root = root
        .canonicalize()
        .with_context(|| format!("can't open {}", root.display()))?;
    let output = root.join("notes.html");
    if let Ok(existing) = fs::read(&output)
        && !existing
            .windows(MARKER.len())
            .any(|w| w == MARKER.as_bytes())
    {
        bail!("notes.html already exists there and wasn't made by this tool");
    }
    let mut all = Vec::new();
    walk(&root, &mut all)?;
    let database = all
        .iter()
        .find(|p| p.file_name().is_some_and(|n| n == "NoteStore.sqlite"))
        .context("no NoteStore.sqlite in that folder; run `extract notes` first")?;

    // `immutable` stops SQLite creating or changing files next to the original.
    let has_wal = database.with_file_name("NoteStore.sqlite-wal").exists();
    if has_wal {
        eprintln!("warning: NoteStore.sqlite-wal is ignored, so the latest edits may be missing");
    }
    let path = database.to_string_lossy();
    let path = path.trim_start_matches(r"\\?\").replace('\\', "/");
    let uri = format!("file:/{}?immutable=1", encode(path.trim_start_matches('/')));
    let db = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    let columns: Vec<String> = db
        .prepare(&format!("PRAGMA table_info({TABLE})"))?
        .query_map([], |r| r.get(1))?
        .collect::<Result<_, _>>()?;
    // Columns come and go between iOS versions.
    let column = |table: &str, name: &str| {
        if columns.iter().any(|c| c == name) {
            format!("{table}.{name}")
        } else {
            "NULL".into()
        }
    };

    let library = Library::load(&db, &column, root.clone(), all)?;
    let (page, summary) = render(&db, &column, &library)?;
    fs::write(&output, page)?;
    println!("{summary}");
    println!(
        "Open {}",
        output.display().to_string().trim_start_matches(r"\\?\")
    );
    Ok(())
}

fn walk(dir: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk(&entry.path(), found)?;
        } else if kind.is_file() {
            found.push(entry.path());
        }
    }
    Ok(())
}

fn uuid_prefix(name: &str) -> Option<String> {
    let id = name.get(..36)?;
    id.bytes()
        .enumerate()
        .all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
        .then(|| id.to_uppercase())
}

/// Percent-encodes a path that uses forward slashes.
fn encode(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~:".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn unzip(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    // No real note is near this; it stops a corrupt one eating all memory.
    GzDecoder::new(data)
        .take(256 << 20)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

impl Library {
    fn load(
        db: &Connection,
        column: &dyn Fn(&str, &str) -> String,
        root: PathBuf,
        all: Vec<PathBuf>,
    ) -> Result<Self> {
        let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for path in all {
            let relative = path.strip_prefix(&root)?.to_path_buf();
            // The first ID in a path is the owner; later ones are versions.
            if let Some(id) = relative
                .iter()
                .skip_while(|c| *c == "Accounts")
                .find_map(|c| uuid_prefix(&c.to_string_lossy()))
            {
                files.entry(id).or_default().push(relative);
            }
        }
        for list in files.values_mut() {
            list.sort();
        }

        let fields = [
            "ZIDENTIFIER",
            "ZTYPEUTI",
            "ZTYPEUTI1",
            "ZPARENTATTACHMENT",
            "ZTITLE",
            "ZURLSTRING",
            "ZALTTEXT",
            "ZMERGEABLEDATA1",
        ]
        .map(|f| column("a", f))
        .join(", ");
        let kinds = [column("a", "ZTYPEUTI"), column("a", "ZTYPEUTI1")];
        let sql = format!(
            "SELECT a.Z_PK, {fields}, m.ZIDENTIFIER, {} FROM {TABLE} a LEFT JOIN {TABLE} m ON m.Z_PK = {}
             WHERE {} IS NOT NULL OR {} IS NOT NULL ORDER BY a.Z_PK",
            column("m", "ZFILENAME"),
            column("a", "ZMEDIA"),
            kinds[0],
            kinds[1],
        );
        let attachments: Vec<Attachment> = db
            .prepare(&sql)?
            .query_map([], |r: &Row| {
                Ok(Attachment {
                    pk: r.get(0)?,
                    id: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    kind: r
                        .get::<_, Option<String>>(2)?
                        .or(r.get(3)?)
                        .unwrap_or_default(),
                    parent: r.get(4)?,
                    title: r.get(5)?,
                    url: r.get(6)?,
                    alt: r.get(7)?,
                    data: r.get(8)?,
                    media_id: r.get(9)?,
                    file_name: r.get(10)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let by_id = attachments
            .iter()
            .enumerate()
            .map(|(i, a)| (a.id.clone(), i))
            .collect();
        Ok(Self {
            root,
            files,
            attachments,
            by_id,
        })
    }

    /// The newest file for an ID inside a folder such as `Media`.
    fn file(&self, id: &str, folder: &str) -> Option<&PathBuf> {
        self.files
            .get(&id.to_uppercase())?
            .iter()
            .filter(|p| {
                p.iter().any(|c| c == folder) && p.extension().is_none_or(|e| e != "encrypted")
            })
            .max_by_key(|p| {
                fs::metadata(self.root.join(p))
                    .and_then(|m| m.modified())
                    .ok()
            })
    }

    fn preview(&self, id: &str) -> Option<&PathBuf> {
        self.files
            .get(&id.to_uppercase())?
            .iter()
            .filter(|p| {
                p.iter().any(|c| c == "Previews")
                    && p.extension()
                        .is_some_and(|e| ["png", "jpg", "jpeg"].iter().any(|x| e == *x))
            })
            .max_by_key(|p| fs::metadata(self.root.join(p)).map_or(0, |m| m.len()))
    }

    fn render(&self, id: &str, kind: &str, depth: usize, stats: &mut Stats) -> String {
        let Some(a) = self.by_id.get(id).map(|i| &self.attachments[*i]) else {
            stats.missing += 1;
            return missing(kind);
        };
        // Hashtags, mentions and links between notes are text.
        if let Some(alt) = &a.alt
            && a.media_id.is_none()
        {
            return format!("<span class=\"tag\">{}</span>", escape(alt));
        }
        if a.kind == "com.apple.notes.table" {
            let table = a.data.as_deref().and_then(unzip).and_then(|data| {
                table_to_html(&data, &mut |id, kind| {
                    if depth > 3 {
                        return missing(kind);
                    }
                    self.render(id, kind, depth + 1, stats)
                })
            });
            return table.unwrap_or_else(|| {
                stats.simplified += 1;
                "<div class=\"gone\">[A table that couldn't be read]</div>".into()
            });
        }
        if let Some(url) = a.url.as_deref().and_then(safe_link) {
            let title = a.title.as_deref().filter(|t| !t.is_empty()).unwrap_or(url);
            return format!(
                "<a class=\"card\" href=\"{0}\" target=\"_blank\" rel=\"noreferrer\">{1}<small>{0}</small></a>",
                escape(url),
                escape(title)
            );
        }
        let children: Vec<&Attachment> = self
            .attachments
            .iter()
            .filter(|c| c.parent == Some(a.pk))
            .collect();
        if !children.is_empty() && depth <= 3 {
            return children
                .iter()
                .map(|c| self.render(&c.id, &c.kind, depth + 1, stats))
                .collect();
        }

        let original = a.media_id.as_deref().and_then(|m| self.file(m, "Media"));
        let fallback = self
            .file(id, "FallbackPDFs")
            .or_else(|| self.file(id, "FallbackImages"));
        let converted = a
            .media_id
            .as_deref()
            .and_then(|m| self.file(m, "notes-photos"));
        let main = original.or(fallback);
        let preview = self.preview(id);
        let Some(file) = main.or(preview) else {
            stats.missing += 1;
            return missing(kind);
        };
        let href = |p: &Path| escape(&encode(&p.to_string_lossy().replace('\\', "/")));
        let name = a
            .file_name
            .as_deref()
            .or(a.title.as_deref())
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                file.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
        let name = escape(&name);
        let extension = file
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let link = href(file);
        let image = |shown: &Path, target: &str| {
            format!(
                "<a class=\"pic\" href=\"{target}\" target=\"_blank\"><img loading=\"lazy\" src=\"{}\" alt=\"{name}\"></a>",
                href(shown)
            )
        };
        match extension.as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => image(file, &link),
            "mov" | "mp4" | "m4v" => {
                let poster = preview
                    .map(|p| format!(" poster=\"{}\"", href(p)))
                    .unwrap_or_default();
                format!(
                    "<video controls preload=\"none\"{poster} src=\"{link}\"></video><a class=\"file\" href=\"{link}\" target=\"_blank\">{name}</a>"
                )
            }
            "m4a" | "mp3" | "wav" | "aac" => format!(
                "<audio controls preload=\"none\" src=\"{link}\"></audio><a class=\"file\" href=\"{link}\" target=\"_blank\">{name}</a>"
            ),
            _ => {
                let card =
                    format!("<a class=\"file\" href=\"{link}\" target=\"_blank\">Open {name}</a>");
                // Browsers can't show HEIC and some others, so show a stand-in.
                match (converted, preview) {
                    (Some(p), _) => image(p, &href(p)),
                    (None, Some(p)) => image(p, &link) + &card,
                    (None, None) => card,
                }
            }
        }
    }
}

fn missing(kind: &str) -> String {
    format!(
        "<div class=\"gone\">[Attachment not in the backup: {}]</div>",
        escape(kind)
    )
}

/// Core Data counts seconds from 2001; the page's script formats Unix time.
fn time(seconds: Option<f64>) -> i64 {
    seconds.map_or(0, |s| s as i64 + 978_307_200)
}

fn render(
    db: &Connection,
    column: &dyn Fn(&str, &str) -> String,
    library: &Library,
) -> Result<(String, String)> {
    let mut folders: HashMap<i64, (String, Option<i64>)> = HashMap::new();
    let mut stmt = db.prepare(&format!(
        "SELECT f.Z_PK, f.ZTITLE2, {} FROM {TABLE} f WHERE f.ZTITLE2 IS NOT NULL",
        column("f", "ZPARENT")
    ))?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        folders.insert(r.get(0)?, (r.get(1)?, r.get(2)?));
    }
    let folder_name = |mut id: Option<i64>| {
        let mut names = Vec::new();
        while let Some((name, parent)) = id.and_then(|i| folders.get(&i)) {
            names.insert(0, name.as_str());
            id = *parent;
            if names.len() > 20 {
                break;
            }
        }
        if names.is_empty() {
            "No folder".to_string()
        } else {
            names.join(" / ")
        }
    };

    let created: Vec<String> = ["ZCREATIONDATE3", "ZCREATIONDATE1", "ZCREATIONDATE2"]
        .iter()
        .map(|c| column("n", c))
        .collect();
    let mut stmt = db.prepare(&format!(
        "SELECT n.Z_PK, n.ZTITLE1, n.ZFOLDER, coalesce({}), {modified}, {}, {}, {}, {}, d.ZDATA
         FROM ZICNOTEDATA d JOIN {TABLE} n ON n.Z_PK = d.ZNOTE
         ORDER BY coalesce({}, 0) DESC, {modified} DESC",
        created.join(", "),
        column("n", "ZMARKEDFORDELETION"),
        column("n", "ZISPASSWORDPROTECTED"),
        column("n", "ZISPINNED"),
        column("n", "ZSNIPPET"),
        column("n", "ZISPINNED"),
        modified = column("n", "ZMODIFICATIONDATE1"),
    ))?;
    let mut rows = stmt.query([])?;
    let mut stats = Stats::default();
    let (mut readable, mut locked, mut absent, mut failed, mut deleted) = (0, 0, 0, 0, 0);
    let mut articles = String::new();
    while let Some(r) = rows.next()? {
        let pk: i64 = r.get(0)?;
        let title: Option<String> = r.get(1)?;
        if r.get::<_, Option<i64>>(5)? == Some(1) {
            deleted += 1;
            continue;
        }
        let is_locked = r.get::<_, Option<i64>>(6)? == Some(1);
        let snippet: Option<String> = r.get(8)?;
        let data: Option<Vec<u8>> = r.get(9)?;
        let snippet_html = escape(snippet.as_deref().unwrap_or(""));
        let body = if is_locked {
            locked += 1;
            "<div class=\"gone\">This note is locked, so its text can't be shown.</div>".into()
        } else if let Some(data) = data {
            let html = unzip(&data).and_then(|raw| {
                let note = Message::parse(&raw)?.message(2)?.message(3)?;
                to_html(note, &mut |id, kind| {
                    library.render(id, kind, 0, &mut stats)
                })
            });
            match html {
                Some(html) => {
                    readable += 1;
                    html
                }
                None => {
                    failed += 1;
                    format!(
                        "<div class=\"gone\">This note couldn't be read. Its preview:</div><div>{snippet_html}</div>"
                    )
                }
            }
        } else {
            absent += 1;
            format!(
                "<div class=\"gone\">The backup has no text for this note. Its preview:</div><div>{snippet_html}</div>"
            )
        };
        let title = title.filter(|t| !t.trim().is_empty());
        writeln!(
            articles,
            "<article id=\"n{pk}\" hidden data-title=\"{}\" data-folder=\"{}\" data-created=\"{}\" data-modified=\"{}\" data-pinned=\"{}\"{}>{body}</article>",
            escape(title.as_deref().unwrap_or("Untitled")),
            escape(&folder_name(r.get(2)?)),
            time(r.get(3)?),
            time(r.get(4)?),
            r.get::<_, Option<i64>>(7)?.unwrap_or(0),
            if is_locked { " data-locked" } else { "" },
        )?;
    }

    let mut summary = format!("{readable} notes readable, {locked} locked");
    for (count, text) in [
        (absent, "with no text in the backup"),
        (failed, "couldn't be read"),
        (deleted, "already deleted on the phone, left out"),
        (stats.missing, "attachments not in the backup"),
        (stats.simplified, "tables couldn't be read"),
    ] {
        if count > 0 {
            write!(summary, ", {count} {text}")?;
        }
    }
    let page = include_str!("notes.html")
        .replacen("{{MARKER}}", MARKER, 1)
        .replacen("{{NOTES}}", &articles, 1);
    Ok((page, summary))
}
