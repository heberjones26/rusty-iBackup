//! Lists and extracts files from a local iPhone backup. Never writes to the backup.

mod names;
mod notes;
mod proto;
mod richtext;

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, BufRead, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use crabapple::{
    Authentication, Backup, backup::models::file::BackupFileEntry, error::BackupError,
};

#[derive(Parser)]
#[command(version, about = "List and extract files from a local iPhone backup")]
struct Cli {
    /// Backup folder (the one containing Manifest.db). Found automatically if omitted.
    #[arg(long, global = true, value_name = "FOLDER")]
    backup: Option<PathBuf>,

    /// Read the backup password from standard input instead of prompting.
    #[arg(long, global = true)]
    password_stdin: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show what is in the backup: a summary, or matching files if you give a filter
    List {
        #[command(flatten)]
        filter: Filter,
    },
    /// Copy decrypted files out of the backup
    Extract {
        #[command(flatten)]
        filter: Filter,
        /// Extract every file in the backup
        #[arg(long, conflicts_with_all = ["what", "domain", "path"])]
        all: bool,
        /// Folder to write to (created if needed)
        #[arg(long, short, value_name = "FOLDER")]
        out: PathBuf,
        /// Replace files in the output folder that differ from the backup
        #[arg(long)]
        overwrite: bool,
    },
    /// Turn extracted notes into a web page you can read and search
    Notes {
        /// The folder you gave to `extract notes --out`
        folder: PathBuf,
    },
}

#[derive(Args)]
struct Filter {
    /// Common kinds of data
    #[arg(value_enum)]
    what: Vec<Category>,
    /// Only domains matching this text (* and ? are wildcards)
    #[arg(long)]
    domain: Option<String>,
    /// Only file paths matching this text (* and ? are wildcards)
    #[arg(long)]
    path: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Category {
    Photos,
    Messages,
    Contacts,
    Notes,
    Calls,
    Voicemail,
    VoiceMemos,
}

impl Category {
    /// `(domain, path)` patterns, in SQLite GLOB syntax and lower case.
    fn patterns(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Photos => &[
                ("camerarolldomain", "media/dcim/*"),
                ("camerarolldomain", "media/photodata/cplassets/*"),
                ("camerarolldomain", "media/photodata/mutations/*"),
            ],
            Self::Messages => &[
                ("homedomain", "library/sms/*"),
                ("mediadomain", "library/sms/*"),
            ],
            Self::Contacts => &[("homedomain", "library/addressbook/*")],
            Self::Notes => &[
                ("appdomaingroup-group.com.apple.notes", "*"),
                ("homedomain", "library/notes/*"),
            ],
            Self::Calls => &[("homedomain", "library/callhistorydb/*")],
            Self::Voicemail => &[("homedomain", "library/voicemail/*")],
            Self::VoiceMemos => &[
                ("appdomaingroup-group.com.apple.voicememos.shared", "*"),
                ("mediadomain", "media/recordings/*"),
            ],
        }
    }
}

struct Row {
    id: String,
    domain: String,
    path: String,
}

impl Filter {
    fn is_empty(&self) -> bool {
        self.what.is_empty() && self.domain.is_none() && self.path.is_none()
    }

    /// Regular files that match any chosen category and every chosen pattern.
    fn find(&self, backup: &Backup) -> Result<Vec<Row>> {
        let mut sql =
            String::from("SELECT fileID, domain, relativePath FROM Files WHERE flags = 1");
        let mut params: Vec<String> = Vec::new();
        if !self.what.is_empty() {
            let mut any = Vec::new();
            for (domain, path) in self.what.iter().flat_map(|c| c.patterns()) {
                any.push("(lower(domain) GLOB ? AND lower(relativePath) GLOB ?)");
                params.extend([domain.to_string(), path.to_string()]);
            }
            sql += &format!(" AND ({})", any.join(" OR "));
        }
        for (column, text) in [("domain", &self.domain), ("relativePath", &self.path)] {
            if let Some(text) = text {
                sql += &format!(" AND lower({column}) GLOB lower(?)");
                params.push(to_glob(text));
            }
        }
        sql += " ORDER BY domain, relativePath, fileID";
        let mut stmt = backup.manifest_db.db()?.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), |r| {
            Ok(Row {
                id: r.get(0)?,
                domain: r.get(1)?,
                path: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Plain text matches anywhere; text with wildcards must match the whole value.
fn to_glob(text: &str) -> String {
    let escaped = text.replace('[', "[[]");
    if text.contains(['*', '?']) {
        escaped
    } else {
        format!("*{escaped}*")
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        // Output was piped to something like `head` that stopped reading.
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    if let Command::Notes { folder } = &cli.command {
        notes::build(folder)?;
        return Ok(ExitCode::SUCCESS);
    }
    let dir = match cli.backup {
        Some(dir) => dir,
        None => find_backup()?,
    };
    // Reject bad arguments before asking for a password.
    if let Command::Extract {
        filter, all, out, ..
    } = &cli.command
    {
        if filter.is_empty() && !all {
            bail!("say what to extract, such as `photos` or `--path report.pdf`, or use --all");
        }
        check_output_folder(out, &dir)?;
    }
    let backup = open(&dir, cli.password_stdin)?;
    match cli.command {
        Command::Notes { .. } => unreachable!("handled above"),
        Command::List { filter } if filter.is_empty() => summary(&backup),
        Command::List { filter } => list_files(&backup, &filter),
        Command::Extract {
            filter,
            out,
            overwrite,
            ..
        } => extract(&backup, &filter, &out, overwrite),
    }
}

/// Looks where Apple Devices and iTunes keep backups.
fn find_backup() -> Result<PathBuf> {
    let roots = [
        std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Apple/MobileSync/Backup")),
        std::env::var_os("APPDATA")
            .map(|h| PathBuf::from(h).join("Apple Computer/MobileSync/Backup")),
    ];
    let mut found: Vec<PathBuf> = roots
        .into_iter()
        .flatten()
        .filter_map(|root| fs::read_dir(root).ok())
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|p| p.join("Manifest.db").is_file() && p.join("Manifest.plist").is_file())
        .collect();
    match found.len() {
        0 => bail!("no backup found in the usual places; pass --backup FOLDER"),
        1 => Ok(found.remove(0)),
        _ => {
            let list: Vec<_> = found.iter().map(|p| format!("  {}", p.display())).collect();
            bail!(
                "found several backups; choose one with --backup:\n{}",
                list.join("\n")
            )
        }
    }
}

/// Resolves `path` even if its last components don't exist yet.
fn resolve(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut missing = Vec::new();
    let mut existing = absolute.as_path();
    loop {
        if let Ok(real) = existing.canonicalize() {
            return Ok(missing.iter().rev().fold(real, |p, name| p.join(name)));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                existing = parent;
            }
            _ => return Ok(absolute),
        }
    }
}

fn check_output_folder(out: &Path, backup: &Path) -> Result<()> {
    let out = resolve(out)?;
    let backup = backup
        .canonicalize()
        .with_context(|| format!("can't open {}", backup.display()))?;
    if out.starts_with(&backup) {
        bail!("the output folder is inside the backup; choose another one");
    }
    Ok(())
}

fn open(dir: &Path, password_stdin: bool) -> Result<Backup> {
    let manifest = plist::Value::from_file(dir.join("Manifest.plist"))
        .with_context(|| format!("can't read a backup in {}", dir.display()))?;
    let encrypted = manifest
        .as_dictionary()
        .and_then(|d| d.get("IsEncrypted"))
        .and_then(plist::Value::as_boolean)
        .unwrap_or(false);
    eprintln!("Backup: {}", dir.display());

    let auth = if encrypted {
        let password = if password_stdin {
            let mut line = String::new();
            io::stdin().lock().read_line(&mut line)?;
            line.trim_end_matches(['\r', '\n']).to_owned()
        } else {
            rpassword::prompt_password("Backup password (typing stays hidden): ")
                .context("can't prompt for the password; run this in a terminal")?
        };
        eprintln!("Unlocking...");
        Authentication::Password(password)
    } else {
        Authentication::None
    };
    match Backup::open(dir, &auth) {
        Err(BackupError::PasswordOrKeyIncorrect | BackupError::KeyUnwrapFailed(_)) => {
            bail!("wrong backup password")
        }
        other => Ok(other?),
    }
}

fn summary(backup: &Backup) -> Result<ExitCode> {
    let mut out = io::stdout().lock();
    writeln!(out, "{:<14}{:>9}", "KIND", "FILES")?;
    for kind in Category::value_variants() {
        let filter = Filter {
            what: vec![*kind],
            domain: None,
            path: None,
        };
        let name = kind.to_possible_value().expect("no skipped variants");
        writeln!(
            out,
            "{:<14}{:>9}",
            name.get_name(),
            filter.find(backup)?.len()
        )?;
    }
    writeln!(out, "\n{:>9}  DOMAIN", "FILES")?;
    let mut stmt = backup.manifest_db.db()?.prepare(
        "SELECT count(*) AS n, domain FROM Files WHERE flags = 1 GROUP BY domain ORDER BY n DESC, domain",
    )?;
    let mut rows = stmt.query([])?;
    let mut total = 0;
    while let Some(row) = rows.next()? {
        let (n, domain): (i64, String) = (row.get(0)?, row.get(1)?);
        total += n;
        writeln!(out, "{n:>9}  {domain}")?;
    }
    writeln!(out, "{total:>9}  total")?;
    Ok(ExitCode::SUCCESS)
}

fn list_files(backup: &Backup, filter: &Filter) -> Result<ExitCode> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    let rows = filter.find(backup)?;
    let mut total = 0;
    for row in &rows {
        // A damaged record shouldn't hide the rest of the listing.
        let size = match backup.get_file(&row.id) {
            Ok(entry) => {
                total += entry.metadata.size;
                human(entry.metadata.size)
            }
            Err(_) => "?".into(),
        };
        writeln!(out, "{size:>10}  {}  {}", row.domain, row.path)?;
    }
    out.flush()?;
    eprintln!("{} files, {}", rows.len(), human(total));
    Ok(ExitCode::SUCCESS)
}

enum Outcome {
    Written,
    Unchanged,
    /// Written, but not the size the backup's index says.
    SizeMismatch(u64),
    /// The output folder has a different file there.
    Conflict,
}

fn extract(backup: &Backup, filter: &Filter, out: &Path, overwrite: bool) -> Result<ExitCode> {
    let rows = filter.find(backup)?;
    if rows.is_empty() {
        eprintln!("Nothing in the backup matches.");
        return Ok(ExitCode::SUCCESS);
    }
    fs::create_dir_all(out).with_context(|| format!("can't create {}", out.display()))?;
    let out = resolve(out)?;

    let mut used = HashSet::new();
    let (mut written, mut unchanged, mut bytes) = (0u64, 0u64, 0u64);
    let mut problems: Vec<String> = Vec::new();
    let mut drawn = Instant::now();
    let live = io::stderr().is_terminal();
    for (i, row) in rows.iter().enumerate() {
        let mut relative = names::safe_path(&row.domain, &row.path);
        // Windows ignores case, iOS doesn't, so two files can claim one name.
        if !used.insert(relative.to_string_lossy().to_lowercase()) {
            relative = names::disambiguate(&relative, &row.id);
            used.insert(relative.to_string_lossy().to_lowercase());
        }
        let result = backup
            .get_file(&row.id)
            .map_err(anyhow::Error::from)
            .and_then(|entry| {
                let outcome = extract_one(backup, &entry, &out.join(&relative), overwrite)?;
                Ok((outcome, entry.metadata.size))
            });
        let label = format!("{}/{}", row.domain, row.path);
        match result {
            Ok((Outcome::Written, size)) => {
                written += 1;
                bytes += size;
            }
            Ok((Outcome::SizeMismatch(actual), size)) => {
                written += 1;
                bytes += actual;
                problems.push(format!(
                    "{label}: extracted, but is {actual} bytes instead of {size}"
                ));
            }
            Ok((Outcome::Unchanged, _)) => unchanged += 1,
            Ok((Outcome::Conflict, _)) => problems.push(format!(
                "{label}: skipped, a different file is already there (use --overwrite)"
            )),
            Err(e) => {
                let full = e.chain().any(|c| {
                    c.downcast_ref::<io::Error>()
                        .is_some_and(|e| e.kind() == io::ErrorKind::StorageFull)
                });
                if full {
                    return Err(e.context("the disk is full; run the same command to resume"));
                }
                problems.push(format!("{label}: {e:#}"));
            }
        }
        if live && (drawn.elapsed() > Duration::from_millis(200) || i + 1 == rows.len()) {
            eprint!("\r{}/{} files, {}   ", i + 1, rows.len(), human(bytes));
            drawn = Instant::now();
        }
    }
    if live {
        eprintln!();
    }

    println!(
        "Extracted {written} files ({}) to {}",
        human(bytes),
        out.display().to_string().trim_start_matches(r"\\?\")
    );
    if unchanged > 0 {
        println!("{unchanged} were already there.");
    }
    if problems.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    eprintln!("{} files had problems:", problems.len());
    for problem in problems.iter().take(20) {
        eprintln!("  {problem}");
    }
    if problems.len() > 20 {
        let log = out.join(format!("problems-{}.txt", std::process::id()));
        fs::write(&log, problems.join("\n"))?;
        eprintln!(
            "  ...full list in {}",
            log.display().to_string().trim_start_matches(r"\\?\")
        );
    }
    Ok(ExitCode::FAILURE)
}

fn extract_one(
    backup: &Backup,
    entry: &BackupFileEntry,
    dest: &Path,
    overwrite: bool,
) -> Result<Outcome> {
    let meta = &entry.metadata;
    let modified = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(meta.last_modified));
    if let Ok(existing) = fs::metadata(dest)
        && !overwrite
    {
        let same = existing.len() == meta.size && existing.modified().ok() == modified;
        return Ok(if same {
            Outcome::Unchanged
        } else {
            Outcome::Conflict
        });
    }

    let source = backup.backup_path.join(entry.source());
    let mut reader: Box<dyn Read> = match fs::metadata(&source) {
        Ok(m) if m.len() == 0 => Box::new(io::empty()),
        // Empty files may have no stored contents at all.
        Err(_) if meta.size == 0 => Box::new(io::empty()),
        Err(e) => return Err(e).context("contents missing from the backup"),
        Ok(_) if backup.is_encrypted() => Box::new(backup.decrypt_entry_stream(entry)?),
        Ok(_) => Box::new(File::open(&source)?),
    };

    fs::create_dir_all(dest.parent().expect("dest is inside the output folder"))?;
    // Write under a temporary name so an interrupted run never leaves a
    // half-written file that looks complete.
    let partial = dest.with_file_name(format!("{}.partial", entry.file_id));
    let result = (|| {
        let mut file = File::create(&partial)?;
        let size = io::copy(&mut reader, &mut file)?;
        if let Some(time) = modified {
            file.set_modified(time)?;
        }
        drop(file);
        fs::rename(&partial, dest)?;
        Ok(size)
    })();
    match result {
        Ok(size) if size == meta.size => Ok(Outcome::Written),
        Ok(size) => Ok(Outcome::SizeMismatch(size)),
        Err(e) => {
            let _ = fs::remove_file(&partial);
            Err(e)
        }
    }
}

fn human(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if value < 1024.0 {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.0;
    }
    format!("{value:.1} TB")
}
