use openidea_patch_export::patch::{self, Io, R};
use std::path::Path;

struct Local { root: String }

fn glob_match(p: &[u8], s: &[u8]) -> bool {
    if p.is_empty() { return s.is_empty(); }
    if p.starts_with(b"**/") { return glob_match(&p[3..], s) || (0..s.len()).any(|i| s[i] == b'/' && glob_match(p, &s[i + 1..])); }
    if p.starts_with(b"**") { return true; }
    if p[0] == b'*' { return (0..=s.len()).take_while(|&i| i == 0 || s[i - 1] != b'/').any(|i| glob_match(&p[1..], &s[i..])); }
    !s.is_empty() && p[0] == s[0] && glob_match(&p[1..], &s[1..])
}

fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let e = e.unwrap(); let p = e.path(); let n = e.file_name().to_string_lossy().to_string();
        if n == ".git" || n == "target" { continue; }
        if p.is_dir() { walk(&p, root, out) } else { out.push(p.strip_prefix(root).unwrap().to_string_lossy().to_string()) }
    }
}

impl Io for Local {
    fn git(&self, args: &[&str]) -> R<String> {
        let o = std::process::Command::new("git").args(args).output().map_err(|e| e.to_string())?;
        if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).into()) } else { Err(String::from_utf8_lossy(&o.stderr).into()) }
    }
    fn read(&self, rel: &str) -> R<Option<Vec<u8>>> {
        let p = Path::new(&self.root).join(rel);
        Ok(if p.is_file() { Some(std::fs::read(p).unwrap()) } else { None })
    }
    fn find(&self, glob: &str, limit: u32) -> R<Vec<String>> {
        let mut all = Vec::new(); walk(Path::new(&self.root), Path::new(&self.root), &mut all);
        Ok(all.into_iter().filter(|f| glob_match(glob.as_bytes(), f.as_bytes())).take(limit as usize).map(|f| format!("{}/{f}", self.root)).collect())
    }
    fn root(&self) -> String { self.root.clone() }
}

#[test]
fn end_to_end() {
    // 用法：PE_ROOT=<项目根目录> [PE_HASHES="<提交号...>"] cargo test --test native -- --nocapture
    let Ok(root) = std::env::var("PE_ROOT") else { return };
    let io = Local { root };
    let repo = patch::locate_repo(&io).unwrap();
    println!("repo={repo:?}");
    let commits = patch::commits(&io, &repo).unwrap();
    println!("commits={}", commits.len());
    let hashes: Vec<String> = match std::env::var("PE_HASHES") {
        Ok(h) => h.split_whitespace().map(String::from).collect(),
        Err(_) => commits.iter().take(3).map(|c| c.0[..8].to_string()).collect(),
    };
    let l = patch::list(&io, &repo, &format!("COMMITS:{} deadbeef1", hashes.join(" "))).unwrap();
    println!("files={:?} missing={:?}", l.files, l.missing);
    let wt = patch::list(&io, &repo, "WORKTREE").unwrap();
    let shown: Vec<&String> = wt.files.iter().filter(|f| patch::exportable(f)).collect();
    println!("worktree exportable={shown:?}");
    println!("worktree={:?} outside={}", wt.files, wt.outside);
    let names: Vec<&str> = l.files.iter().take(2).map(|f| f.rsplit('/').next().unwrap()).collect();
    let (m, miss) = patch::match_names(&io, &repo, &format!("{}\nNope.java", names.join("\n"))).unwrap();
    println!("match={m:?} missing={miss:?}");
    let pre = if repo.is_empty() { String::new() } else { format!("{repo}/") };
    let sel: Vec<String> = l.files.iter().filter(|f| f.ends_with(".java")).take(2).map(|f| format!("{pre}{f}")).collect();
    let (r2, ex) = patch::expand(&io, &sel).unwrap();
    println!("expand repo={r2:?} files={ex:?}");
    for st in ["classes", "webinf", "package"] {
        let p = patch::build(&io, &repo, &ex, st, false).unwrap();
        std::fs::write(std::env::temp_dir().join(format!("pe-{st}-{}", p.name)), &p.zip).unwrap();
        println!("{st}: {} count={} warn={:?}", p.name, p.count, p.warnings);
    }
    let p = patch::build(&io, &repo, &l.files, "classes", true).unwrap();
    std::fs::write(std::env::temp_dir().join(format!("pe-mixed-{}", p.name)), &p.zip).unwrap();
    println!("mixed: {} count={} warn={:?}", p.name, p.count, p.warnings);
}

#[test]
fn java_dir_xml() {
    let Ok(root) = std::env::var("PE_ROOT") else { return };
    let io = Local { root };
    let repo = patch::locate_repo(&io).unwrap();
    let xml = "svc-a/src/main/java/com/acme/UserMapper.xml";
    if io.read(&format!("{repo}/svc-a/target/classes/com/acme/UserMapper.xml")).unwrap().is_none() { return }
    let p = patch::build(&io, &repo, &[xml.to_string()], "classes", false).unwrap();
    println!("xml: {} {:?} {:?}", p.name, p.log, p.warnings);
    assert_eq!(p.count, 1);
}
