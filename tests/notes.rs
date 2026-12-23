//! Builds a made-up notes folder and checks the page made from it.

use std::{fs, io::Write, path::Path, process::Command};

use flate2::{Compression, write::GzEncoder};
use rusqlite::{Connection, params};

fn varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while n > 127 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
    out
}
fn int(field: u64, value: u64) -> Vec<u8> {
    [varint(field << 3), varint(value)].concat()
}
fn bytes(field: u64, value: impl AsRef<[u8]>) -> Vec<u8> {
    let value = value.as_ref();
    [
        varint(field << 3 | 2),
        varint(value.len() as u64),
        value.to_vec(),
    ]
    .concat()
}
fn zip(data: Vec<u8>) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(&data).unwrap();
    gz.finish().unwrap()
}
fn text_message(runs: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let text: String = runs.iter().map(|r| r.0).collect();
    let mut out = bytes(2, text);
    for (part, format) in runs {
        let length = int(1, part.encode_utf16().count() as u64);
        out.extend(bytes(5, [length, format.clone()].concat()));
    }
    out
}
fn note(runs: &[(&str, Vec<u8>)]) -> Vec<u8> {
    zip(bytes(2, bytes(3, text_message(runs))))
}
fn style(kind: u64, extra: Vec<u8>) -> Vec<u8> {
    bytes(2, [int(1, kind), extra].concat())
}
fn embed(id: &str, kind: &str) -> Vec<u8> {
    bytes(12, [bytes(1, id), bytes(2, kind)].concat())
}

/// A 2x2 table whose stored column order is the reverse of the order on screen.
fn table() -> Vec<u8> {
    let object = |i: u64| int(6, i);
    let reference = |uuid: u64| bytes(13, [int(1, 1), bytes(3, bytes(2, int(2, uuid)))].concat());
    let pair = |k: u64, v: u64| bytes(1, [bytes(1, object(k)), bytes(2, object(v))].concat());
    let ordered = |ids: [u8; 2]| {
        let array: Vec<u8> = ids
            .iter()
            .flat_map(|id| bytes(2, bytes(2, [*id; 16])))
            .collect();
        bytes(16, bytes(1, bytes(1, array)))
    };
    let cell = |t: &str| bytes(10, text_message(&[(t, vec![])]));
    let entry = |key: u64, target: u64| bytes(3, [int(1, key), bytes(2, object(target))].concat());
    let objects = [
        bytes(
            13,
            [int(1, 0), entry(0, 1), entry(1, 2), entry(2, 3)].concat(),
        ),
        ordered([0, 1]),                             // rows
        ordered([3, 2]),                             // columns, reversed
        bytes(6, [pair(6, 8), pair(7, 9)].concat()), // column -> cells
        reference(0),
        reference(1),
        reference(2),
        reference(3),
        bytes(6, [pair(4, 10), pair(5, 11)].concat()),
        bytes(6, [pair(4, 12), pair(5, 13)].concat()),
        cell("r0c1"),
        cell("r1c1"),
        cell("r0c0"),
        cell("r1c0"),
    ];
    let mut data: Vec<u8> = objects.iter().flat_map(|o| bytes(3, o)).collect();
    for key in ["crRows", "crColumns", "cellColumns"] {
        data.extend(bytes(4, key));
    }
    for kind in ["com.apple.notes.ICTable", "com.apple.CRDT.NSUUID"] {
        data.extend(bytes(5, kind));
    }
    for id in 0..4u8 {
        data.extend(bytes(6, [id; 16]));
    }
    zip(bytes(2, bytes(3, data)))
}

fn id(n: u8) -> String {
    format!("{n:08X}-0000-4000-8000-000000000000")
}

#[test]
fn builds_page() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("notes page #1");
    let _ = fs::remove_dir_all(&root);
    let store = root.join("AppDomainGroup-group.com.apple.notes");
    let put = |path: String, data: &[u8]| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    };
    let base = "AppDomainGroup-group.com.apple.notes";
    let png = include_bytes!("dot.png");
    put(
        format!("{base}/Media/{}/1_{}/my photo.png", id(11), id(90)),
        png,
    );
    put(
        format!("{base}/Media/{}/1_{}/IMG 2.HEIC", id(12), id(91)),
        b"heic",
    );
    put(
        format!(
            "{base}/Previews/{}-1-384x288-0/1_{}/Preview.png",
            id(2),
            id(92)
        ),
        png,
    );
    put(
        format!(
            "{base}/FallbackImages/{}/1_{}/FallbackImage.png",
            id(4),
            id(93)
        ),
        png,
    );

    let db = Connection::open(store.join("NoteStore.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE ZICCLOUDSYNCINGOBJECT (Z_PK INTEGER PRIMARY KEY, ZIDENTIFIER, ZTITLE, ZTITLE1, ZTITLE2, ZFOLDER, ZPARENT,
           ZCREATIONDATE3, ZMODIFICATIONDATE1, ZMARKEDFORDELETION, ZISPASSWORDPROTECTED, ZISPINNED, ZSNIPPET, ZTYPEUTI,
           ZTYPEUTI1, ZPARENTATTACHMENT, ZURLSTRING, ZALTTEXT, ZMERGEABLEDATA1, ZMEDIA, ZFILENAME);
         CREATE TABLE ZICNOTEDATA (ZNOTE, ZDATA);
         INSERT INTO ZICCLOUDSYNCINGOBJECT (Z_PK, ZTITLE2, ZPARENT) VALUES (1, 'Home', NULL), (2, 'Recipes', 1);",
    )
    .unwrap();
    let add_note = |pk: i64, title: &str, deleted: i64, locked: i64, data: Option<Vec<u8>>| {
        db.execute(
            "INSERT INTO ZICCLOUDSYNCINGOBJECT (Z_PK, ZTITLE1, ZFOLDER, ZCREATIONDATE3, ZMODIFICATIONDATE1, ZMARKEDFORDELETION, ZISPASSWORDPROTECTED, ZSNIPPET)
             VALUES (?, ?, 2, 700000000.5, 700000001.5, ?, ?, 'the snippet')",
            params![pk, title, deleted, locked],
        )
        .unwrap();
        db.execute("INSERT INTO ZICNOTEDATA VALUES (?, ?)", params![pk, data])
            .unwrap();
    };
    let done = bytes(5, int(2, 1));
    add_note(
        10,
        "Main <b>",
        0,
        0,
        Some(note(&[
            ("Main 🎂 title\n", style(0, vec![])),
            ("plain ", vec![]),
            ("bold", int(5, 1)),
            (" <script>alert(1)</script>\n", vec![]),
            ("first\nsecond\n", style(102, vec![])),
            ("bought\n", style(103, done)),
            ("todo\n", style(103, vec![])),
            ("site", bytes(9, "https://example.com/?a=1&b=2")),
            ("bad\n", bytes(9, "javascript:alert(1)")),
            ("\u{fffc}", embed(&id(1), "public.png")),
            ("\u{fffc}", embed(&id(2), "public.heic")),
            ("\u{fffc}", embed(&id(3), "com.apple.notes.table")),
            ("\u{fffc}", embed(&id(4), "com.apple.drawing.2")),
            ("\u{fffc}", embed(&id(5), "public.gone")),
            ("\nlast line", vec![]),
        ])),
    );
    add_note(11, "Secret", 0, 1, Some(b"ciphertext".to_vec()));
    add_note(
        12,
        "Removed",
        1,
        0,
        Some(note(&[("should not appear", vec![])])),
    );
    add_note(13, "Cloud only", 0, 0, None);
    add_note(14, "Broken", 0, 0, Some(b"nonsense".to_vec()));
    let media = "INSERT INTO ZICCLOUDSYNCINGOBJECT (Z_PK, ZIDENTIFIER, ZFILENAME) VALUES (?, ?, ?)";
    db.execute(media, params![21, id(11), "my photo.png"])
        .unwrap();
    db.execute(media, params![22, id(12), "IMG 2.HEIC"])
        .unwrap();
    let attach = "INSERT INTO ZICCLOUDSYNCINGOBJECT (ZIDENTIFIER, ZTYPEUTI, ZMEDIA, ZMERGEABLEDATA1) VALUES (?, ?, ?, ?)";
    let none = None::<Vec<u8>>;
    db.execute(attach, params![id(1), "public.png", 21, none])
        .unwrap();
    db.execute(attach, params![id(2), "public.heic", 22, none])
        .unwrap();
    db.execute(
        attach,
        params![id(3), "com.apple.notes.table", None::<i64>, table()],
    )
    .unwrap();
    db.execute(
        attach,
        params![id(4), "com.apple.drawing.2", None::<i64>, none],
    )
    .unwrap();
    db.close().unwrap();

    let before = fs::read(store.join("NoteStore.sqlite")).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_iphone-backup"))
            .arg("notes")
            .arg(&root)
            .output()
            .unwrap()
    };
    let output = run();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("1 notes readable, 1 locked, 1 with no text in the backup, 1 couldn't be read, 1 already deleted on the phone, left out, 1 attachments not in the backup"),
        "{stdout}"
    );
    let page = fs::read_to_string(root.join("notes.html")).unwrap();
    for expected in [
        "<div class=\"t\">Main 🎂 title</div>",
        "plain <b>bold</b> &lt;script&gt;alert(1)&lt;/script&gt;",
        "<span class=\"k\">1.</span><div>first</div>",
        "<span class=\"k\">2.</span><div>second</div>",
        "<div class=\"li done\"><span class=\"k\">&#9745;</span><div>bought</div>",
        "<span class=\"k\">&#9744;</span><div>todo</div>",
        "<a href=\"https://example.com/?a=1&amp;b=2\"",
        "my%20photo.png",
        "Preview.png",
        "Open IMG 2.HEIC",
        "FallbackImage.png",
        "Attachment not in the backup: public.gone",
        "last line",
        "data-title=\"Main &lt;b&gt;\"",
        "data-folder=\"Home / Recipes\"",
        "data-created=\"1678307200\"",
        "This note is locked",
        "the snippet",
    ] {
        assert!(page.contains(expected), "missing {expected}\n{page}");
    }
    let flat = page
        .replace("<div class=\"p\">", "")
        .replace("</div>\n", "");
    assert!(
        flat.contains(
            "<table><tr><td>r0c0</td><td>r0c1</td></tr><tr><td>r1c0</td><td>r1c1</td></tr></table>"
        ),
        "{flat}"
    );
    assert!(!page.contains("javascript:"));
    assert!(!page.contains("should not appear"));

    // A converted photo replaces the small preview.
    put(format!("notes-photos/{}.jpg", id(12)), b"jpg");
    assert!(run().status.success());
    let page = fs::read_to_string(root.join("notes.html")).unwrap();
    assert!(page.contains(&format!("src=\"notes-photos/{}.jpg\"", id(12))));
    assert!(!page.contains("Preview.png"));

    assert_eq!(before, fs::read(store.join("NoteStore.sqlite")).unwrap());
    fs::write(root.join("notes.html"), "mine").unwrap();
    assert!(!run().status.success());
    assert_eq!(fs::read(root.join("notes.html")).unwrap(), b"mine");
    fs::remove_file(root.join("notes.html")).unwrap();
    assert!(run().status.success());
}
