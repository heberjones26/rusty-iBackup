//! Runs the program against a small encrypted backup built the way iOS lays one out.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use aes_kw::{KeyInit, KwAes256};
use crabapple::backup::{
    crypto::{aes_encrypt_cbc_with_padding, derive_key_from_password},
    models::keyring::EncryptionKey,
};
use plist::{Dictionary, Uid, Value};

const PASSWORD: &str = "correct horse";
const CLASS: u32 = 3;
const CLASS_KEY: [u8; 32] = [7; 32];
const MTIME: u64 = 1_700_000_000;

fn wrap(kek: &[u8], key: &[u8; 32]) -> Vec<u8> {
    let mut out = vec![0; 40];
    KwAes256::new_from_slice(kek)
        .unwrap()
        .wrap_key(key, &mut out)
        .unwrap();
    out
}

fn encrypt(data: &[u8], key: &[u8; 32]) -> Vec<u8> {
    aes_encrypt_cbc_with_padding(data, &EncryptionKey::from(key.to_vec())).unwrap()
}

fn dict(items: Vec<(&str, Value)>) -> Value {
    Value::Dictionary(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn keybag() -> Vec<u8> {
    let master =
        derive_key_from_password(PASSWORD.as_bytes(), b"salt-one", 10, b"salt-two", 10).unwrap();
    let mut bag = Vec::new();
    let mut put = |tag: &[u8; 4], data: &[u8]| {
        bag.extend(tag);
        bag.extend((data.len() as u32).to_be_bytes());
        bag.extend(data);
    };
    put(b"VERS", &5u32.to_be_bytes());
    put(b"TYPE", &1u32.to_be_bytes());
    put(b"UUID", &[1; 16]);
    put(b"HMCK", &[0; 40]);
    put(b"WRAP", &0u32.to_be_bytes());
    put(b"SALT", b"salt-two");
    put(b"ITER", &10u32.to_be_bytes());
    put(b"DPWT", &1u32.to_be_bytes());
    put(b"DPIC", &10u32.to_be_bytes());
    put(b"DPSL", b"salt-one");
    put(b"UUID", &[2; 16]);
    put(b"CLAS", &CLASS.to_be_bytes());
    put(b"WRAP", &2u32.to_be_bytes());
    put(b"KTYP", &0u32.to_be_bytes());
    put(b"WPKY", &wrap(&master, &CLASS_KEY));
    bag
}

fn wrapped_with_class(key: &[u8; 32]) -> Vec<u8> {
    [CLASS.to_le_bytes().to_vec(), wrap(&CLASS_KEY, key)].concat()
}

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(name: &str, encrypted: bool) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&root);
        let backup = root.join("backup");
        fs::create_dir_all(&backup).unwrap();
        fs::create_dir_all(root.join("tmp")).unwrap();

        let plain_db = root.join("plain.db");
        let db = rusqlite::Connection::open(&plain_db).unwrap();
        db.execute_batch(
            "CREATE TABLE Files (fileID TEXT PRIMARY KEY, domain TEXT, relativePath TEXT, flags INTEGER, file BLOB)",
        )
        .unwrap();
        for (i, (domain, path, data)) in files().into_iter().enumerate() {
            let id = format!("{i:02x}{:038x}", 0xabc);
            let key = [i as u8 + 20; 32];
            let mut object = Dictionary::new();
            for (name, value) in [
                ("LastModified", MTIME),
                ("Flags", 0),
                ("GroupID", 501),
                ("LastStatusChange", MTIME),
                ("Birth", MTIME),
                ("Size", data.len() as u64),
                ("Mode", 0o100644),
                ("UserID", 501),
                ("InodeNumber", i as u64),
                ("ProtectionClass", CLASS as u64),
            ] {
                object.insert(name.into(), value.into());
            }
            let mut objects = vec![Value::String("$null".into())];
            if encrypted {
                object.insert("EncryptionKey".into(), Value::Uid(Uid::new(2)));
            }
            objects.push(Value::Dictionary(object));
            objects.push(dict(vec![(
                "NS.data",
                Value::Data(wrapped_with_class(&key)),
            )]));
            let mut blob = Vec::new();
            dict(vec![
                ("$top", dict(vec![("root", Value::Uid(Uid::new(1)))])),
                ("$objects", Value::Array(objects)),
            ])
            .to_writer_binary(&mut blob)
            .unwrap();
            db.execute(
                "INSERT INTO Files VALUES (?, ?, ?, 1, ?)",
                rusqlite::params![id, domain, path, blob],
            )
            .unwrap();
            let folder = backup.join(&id[..2]);
            fs::create_dir_all(&folder).unwrap();
            let stored = if encrypted {
                encrypt(&data, &key)
            } else {
                data
            };
            fs::write(folder.join(&id), stored).unwrap();
        }
        db.close().unwrap();

        let db_key = [9; 32];
        let bytes = fs::read(&plain_db).unwrap();
        let stored = if encrypted {
            encrypt(&bytes, &db_key)
        } else {
            bytes
        };
        fs::write(backup.join("Manifest.db"), stored).unwrap();
        let mut manifest = vec![
            ("IsEncrypted", Value::Boolean(encrypted)),
            ("Version", "10.0".into()),
            ("Date", Value::Date(std::time::SystemTime::now().into())),
            ("SystemDomainsVersion", "24.0".into()),
            ("WasPasscodeSet", Value::Boolean(true)),
            ("Applications", dict(vec![])),
            (
                "Lockdown",
                dict(vec![
                    ("DeviceName", "Test".into()),
                    ("ProductType", "iPhone14,2".into()),
                    ("ProductVersion", "26.0".into()),
                    ("BuildVersion", "23A000".into()),
                    ("SerialNumber", "TEST".into()),
                    ("UniqueDeviceID", "TEST".into()),
                ]),
            ),
        ];
        if encrypted {
            manifest.push(("BackupKeyBag", Value::Data(keybag())));
            manifest.push(("ManifestKey", Value::Data(wrapped_with_class(&db_key))));
        }
        dict(manifest)
            .to_file_binary(backup.join("Manifest.plist"))
            .unwrap();
        Self { root }
    }

    fn run(&self, password: &str, args: &[&str]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_iphone-backup"))
            .current_dir(&self.root)
            // The decrypted index goes to a fixed name in the temp folder.
            .env("TMP", self.root.join("tmp"))
            .env("TEMP", self.root.join("tmp"))
            .env("TMPDIR", self.root.join("tmp"))
            .args(["--backup", "backup", "--password-stdin"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The program may exit before reading this.
        let _ = writeln!(child.stdin.take().unwrap(), "{password}");
        child.wait_with_output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(PASSWORD, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn fails(&self, password: &str, args: &[&str], message: &str) {
        let output = self.run(password, args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?} should fail");
        assert!(stderr.contains(message), "{stderr}");
    }
}

fn files() -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let big = (0..300_001u32).map(|i| (i % 251) as u8).collect();
    vec![
        ("CameraRollDomain", "Media/DCIM/100APPLE/IMG_0001.HEIC", big),
        (
            "CameraRollDomain",
            "Media/DCIM/100APPLE/IMG_0002.JPG",
            vec![5; 8192],
        ),
        (
            "CameraRollDomain",
            "Media/PhotoData/Photos.sqlite",
            b"db".to_vec(),
        ),
        ("HomeDomain", "Library/SMS/sms.db", b"messages".to_vec()),
        ("HomeDomain", "Library/empty", vec![]),
        (
            "AppDomain-com.example.app",
            "Documents/Report: final?.txt",
            b"upper".to_vec(),
        ),
        (
            "AppDomain-com.example.app",
            "Documents/report: FINAL?.txt",
            b"lower".to_vec(),
        ),
        (
            "AppDomain-com.example.app",
            "Documents/../../../escape.txt",
            b"esc".to_vec(),
        ),
    ]
}

fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(snapshot(&path));
        } else {
            let data = fs::read(&path).unwrap();
            found.push((path, data));
        }
    }
    found.sort();
    found
}

fn extract_everything(name: &str, encrypted: bool) {
    let f = Fixture::new(name, encrypted);
    let before = snapshot(&f.root.join("backup"));
    f.ok(&["extract", "--all", "-o", "out"]);

    let mut got: Vec<_> = snapshot(&f.root.join("out"))
        .into_iter()
        .map(|(_, data)| data)
        .collect();
    let mut want: Vec<_> = files().into_iter().map(|(_, _, data)| data).collect();
    got.sort();
    want.sort();
    assert!(got == want, "extracted contents differ");

    let photo = f
        .root
        .join("out/CameraRollDomain/Media/DCIM/100APPLE/IMG_0001.HEIC");
    let modified = fs::metadata(photo).unwrap().modified().unwrap();
    assert_eq!(
        modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
        MTIME
    );
    assert!(!f.root.join("escape.txt").exists());
    assert_eq!(before, snapshot(&f.root.join("backup")), "backup changed");
    assert!(
        snapshot(&f.root.join("tmp")).is_empty(),
        "index left behind"
    );
}

#[test]
fn extracts_encrypted() {
    extract_everything("encrypted", true);
}

#[test]
fn extracts_unencrypted() {
    extract_everything("unencrypted", false);
}

#[test]
fn list_and_filters() {
    let f = Fixture::new("list", true);
    let summary = f.ok(&["list"]);
    assert!(summary.contains("HomeDomain"), "{summary}");
    assert!(summary.contains("8  total"), "{summary}");
    let photos = f.ok(&["list", "photos"]);
    assert_eq!(photos.lines().count(), 2, "{photos}");
    assert_eq!(f.ok(&["list", "--path", "SMS.db"]).lines().count(), 1);
    assert_eq!(f.ok(&["list", "--path", "*.jpg"]).lines().count(), 1);
    assert_eq!(f.ok(&["list", "--domain", "example"]).lines().count(), 3);
}

#[test]
fn rerun_keeps_changed_files() {
    let f = Fixture::new("rerun", true);
    let args = ["extract", "messages", "-o", "out"];
    let file = f.root.join("out/HomeDomain/Library/SMS/sms.db");
    f.ok(&args);
    assert!(f.ok(&args).contains("1 were already there"));
    fs::write(&file, "mine").unwrap();
    f.fails(PASSWORD, &args, "a different file is already there");
    assert_eq!(fs::read(&file).unwrap(), b"mine");
    f.ok(&["extract", "messages", "-o", "out", "--overwrite"]);
    assert_eq!(fs::read(&file).unwrap(), b"messages");
}

#[test]
fn refuses_bad_input() {
    let f = Fixture::new("refuses", true);
    f.fails("wrong", &["list"], "wrong backup password");
    f.fails(PASSWORD, &["extract", "-o", "out"], "say what to extract");
    f.fails(
        PASSWORD,
        &["extract", "--all", "-o", "backup/new/out"],
        "inside the backup",
    );
}

#[test]
fn reports_missing_contents_and_continues() {
    let f = Fixture::new("missing", true);
    let id = format!("00{:038x}", 0xabc);
    fs::remove_file(f.root.join("backup/00").join(id)).unwrap();
    f.fails(
        PASSWORD,
        &["extract", "photos", "-o", "out"],
        "contents missing from the backup",
    );
    assert!(
        f.root
            .join("out/CameraRollDomain/Media/DCIM/100APPLE/IMG_0002.JPG")
            .exists()
    );
}
