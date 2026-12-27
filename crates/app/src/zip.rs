//! Puts a folder of text files into one zip, for phones, where a folder can't be handed over.

use std::{io, path::Path};

/// Android copies the result several times on its way to the file.
const MOST: usize = 200 * 1024 * 1024;

pub fn folder(dir: &Path) -> io::Result<Vec<u8>> {
    let (mut out, mut list, mut count) = (vec![], vec![], 0u16);
    let mut todo = vec![(dir.to_path_buf(), String::new())];
    while let Some((d, under)) = todo.pop() {
        let mut l: Vec<_> = match std::fs::read_dir(&d) { Ok(l) => l.flatten().collect(), Err(_) if under.is_empty() => vec![], Err(e) => return Err(e) };
        l.sort_by_key(|e| e.file_name());
        for e in l {
            let (kind, name) = (e.file_type()?, format!("{under}{}", e.file_name().to_string_lossy()));
            if kind.is_dir() { todo.push((e.path(), format!("{name}/"))); continue }
            // Links could lead anywhere.
            if !kind.is_file() { continue }
            let raw = std::fs::read(e.path())?;
            let mut z = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::fast());
            io::Write::write_all(&mut z, &raw)?;
            let small = z.finish()?;
            let mut crc = flate2::Crc::new();
            crc.update(&raw);
            let at = out.len() as u32;
            // Version, UTF-8 names, deflate, 1 January 1980.
            let mut head = vec![];
            for n in [20u16, 0x800, 8, 0, 0x21] { head.extend(n.to_le_bytes()) }
            for n in [crc.sum(), small.len() as u32, raw.len() as u32] { head.extend(n.to_le_bytes()) }
            for n in [name.len() as u16, 0] { head.extend(n.to_le_bytes()) }
            out.extend(b"PK\x03\x04"); out.extend(&head); out.extend(name.as_bytes()); out.extend(small);
            list.extend(b"PK\x01\x02\x14\x00"); list.extend(&head); list.extend([0; 10]); list.extend(at.to_le_bytes()); list.extend(name.as_bytes());
            count = count.checked_add(1).ok_or_else(|| io::Error::other("There are too many files to put in one"))?;
            if out.len() > MOST { return Err(io::Error::other("It's over 200 MB, too much for one file")) }
        }
    }
    if count == 0 { return Ok(vec![]) }
    let (at, size) = (out.len() as u32, list.len() as u32);
    out.extend(list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    for n in [count, count] { out.extend(n.to_le_bytes()) }
    for n in [size, at] { out.extend(n.to_le_bytes()) }
    out.extend([0, 0]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn other_programs_can_open_it() {
        let d = std::env::temp_dir().join(format!("rl-zip-{}", std::process::id()));
        std::fs::create_dir_all(d.join("a/IRC/Libera")).unwrap();
        assert!(super::folder(&d.join("missing")).unwrap().is_empty());
        std::fs::write(d.join("a/IRC/Libera/#rust 2026.log"), "hello\n".repeat(500)).unwrap();
        std::fs::write(d.join("a/é.txt"), "").unwrap();
        std::fs::write(d.join("x.zip"), super::folder(&d.join("a")).unwrap()).unwrap();
        // Python checks the sums, sizes and positions.
        if let Ok(o) = std::process::Command::new("python3").args(["-I", "-c", "import sys,zipfile;z=zipfile.ZipFile(sys.argv[1]);assert z.testzip() is None;print(sorted((i.filename,i.file_size) for i in z.infolist()))"]).arg(d.join("x.zip")).output() {
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "[('IRC/Libera/#rust 2026.log', 3000), ('é.txt', 0)]");
        }
        std::fs::remove_dir_all(d).unwrap();
    }
}
