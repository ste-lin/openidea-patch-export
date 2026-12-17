//! 补丁的核心逻辑：找后端 Maven 仓库、列改动文件、收集 class / 资源、打 zip。
//! 不依赖 OpenIDEA，所有外部访问都走 [`Io`]，插件里由宿主接口实现，测试里由本机实现。
//!
//! 路径约定：除特别说明外都是相对项目根目录、用 `/` 分隔（Windows 也一样）；
//! 「仓库」指后端 Maven 项目目录（最外层含 pom.xml 的目录），改动文件相对它。

use crate::classfile;
use crate::zip::ZipWriter;

pub type R<T> = Result<T, String>;

pub trait Io {
    /// 运行 `git <args>`，返回标准输出；退出码非 0 时返回错误（带标准错误）
    fn git(&self, args: &[&str]) -> R<String>;
    /// 读项目里的文件（相对项目根）；不存在返回 None
    fn read(&self, rel: &str) -> R<Option<Vec<u8>>>;
    /// 按 glob 找项目里的文件（相对项目根，不含被 git 忽略的文件）
    fn find(&self, glob: &str, limit: u32) -> R<Vec<String>>;
    /// 项目根目录的绝对路径（给 git -C 用）
    fn root(&self) -> String;
}

/// 目录结构：脚本值、压缩包里的前缀
pub fn prefix_of(structure: &str) -> R<&'static str> {
    match structure {
        "classes" => Ok("classes"),
        "webinf" => Ok("WEB-INF/classes"),
        "package" => Ok(""),
        other => Err(tr!("Unknown folder layout {other}", "未知的目录结构 {other}")),
    }
}

fn join(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_string(),
        (_, true) => a.to_string(),
        _ => format!("{a}/{b}"),
    }
}

fn parent(p: &str) -> &str {
    p.rfind('/').map_or("", |i| &p[..i])
}

fn abs(io: &dyn Io, rel: &str) -> String {
    let root = io.root();
    if rel.is_empty() { root } else { format!("{}/{rel}", root.trim_end_matches(['/', '\\'])) }
}

/// `git -c core.quotepath=off -C <仓库> <args>`
fn git(io: &dyn Io, repo: &str, args: &[&str]) -> R<String> {
    let dir = abs(io, repo);
    let mut all = vec!["-c", "core.quotepath=off", "-C", dir.as_str()];
    all.extend_from_slice(args);
    io.git(&all)
}

fn lines(s: &str) -> impl Iterator<Item = &str> {
    s.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.is_empty())
}

/// 把宿主给的绝对路径变成相对项目根的路径
pub fn to_rel(io: &dyn Io, path: &str) -> Option<String> {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_string();
    let root = norm(&io.root());
    let p = norm(path);
    if p == root {
        return Some(String::new());
    }
    let lower_match = p.len() > root.len()
        && p.as_bytes()[root.len()] == b'/'
        && p[..root.len()].eq_ignore_ascii_case(&root);
    lower_match.then(|| p[root.len() + 1..].to_string())
}

fn exists(io: &dyn Io, rel: &str) -> R<bool> {
    Ok(io.read(rel)?.is_some())
}

/// 后端仓库：项目根有 pom.xml 就是它；否则找 3 层以内、含 Java 源码、路径最短的 pom 目录
pub fn locate_repo(io: &dyn Io) -> R<String> {
    let repo = if exists(io, "pom.xml")? {
        String::new()
    } else {
        let mut dirs: Vec<String> = io
            .find("**/pom.xml", 500)?
            .iter()
            .filter_map(|p| to_rel(io, p))
            .map(|p| parent(&p).to_string())
            .filter(|d| !d.contains("node_modules") && d.matches('/').count() < 3)
            .collect();
        dirs.sort_by_key(|d| (d.len(), d.clone()));
        dirs.dedup();
        let mut found = None;
        for d in dirs {
            let java = io.find(&format!("{}**/*.java", if d.is_empty() { String::new() } else { format!("{d}/") }), 50)?;
            if java.iter().any(|j| j.replace('\\', "/").contains("/src/main/java/")) {
                found = Some(d);
                break;
            }
        }
        found.ok_or_else(|| tr!("No Maven project (pom.xml) found. Open the backend folder, or the parent folder that holds frontend and backend.", "没找到 Maven 后端仓库（pom.xml），请确认打开的是前后端父文件夹或后端目录"))?
    };
    git(io, &repo, &["rev-parse", "--is-inside-work-tree"])
        .map_err(|_| tr!("{} is not in a Git repository", "{} 不在 git 仓库里", abs(io, &repo)))?;
    Ok(repo)
}

/// 最近 30 条提交：(完整 hash, 显示文字)
pub fn commits(io: &dyn Io, repo: &str) -> R<Vec<(String, String)>> {
    let out = git(io, repo, &["log", "-30", "--pretty=format:%H%x09%h %ad %an  %s", "--date=format:%m-%d %H:%M"])?;
    Ok(lines(&out)
        .filter_map(|l| l.split_once('\t'))
        .map(|(h, label)| (h.to_string(), label.to_string()))
        .collect())
}

fn rev_ok(io: &dyn Io, repo: &str, rev: &str) -> bool {
    git(io, repo, &["rev-parse", "--verify", "-q", &format!("{rev}^{{commit}}")]).is_ok()
}

/// 把 AUTO:<文本> 解析成 RANGE:<ref> 或 COMMIT:<rev>
fn resolve(io: &dyn Io, repo: &str, base: &str) -> R<String> {
    let Some(text) = base.strip_prefix("AUTO:") else { return Ok(base.to_string()) };
    let t = text.trim();
    if t.is_empty() {
        return Err(tr!("No commit or branch given", "基准为空"));
    }
    for r in [format!("refs/heads/{t}"), format!("refs/remotes/{t}"), t.to_string()] {
        if r.starts_with("refs/") && !r.starts_with("refs/tags/")
            && git(io, repo, &["show-ref", "--verify", "-q", &r]).is_ok()
        {
            return Ok(format!("RANGE:{r}"));
        }
    }
    if rev_ok(io, repo, t) {
        return Ok(format!("COMMIT:{t}"));
    }
    Err(tr!("No such commit or branch: {t}", "找不到提交或分支：{t}"))
}

/// 一个基准下的改动文件（相对仓库，已删除的不算）。`relative = false` 时列整个 git 仓库的改动。
fn diff_names(io: &dyn Io, repo: &str, base: &str, relative: bool) -> R<Vec<String>> {
    let rel = if relative { "--relative" } else { "--no-relative" };
    let mut out = Vec::new();
    match base {
        "WORKTREE" => {
            out.extend(lines(&git(io, repo, &["diff", "--name-only", rel, "--diff-filter=d", "HEAD"])?).map(String::from));
            let mut args = vec!["ls-files", "--others", "--exclude-standard"];
            if !relative {
                args.push("--full-name");
                args.push(":/");
            }
            out.extend(lines(&git(io, repo, &args)?).map(String::from));
        }
        b if b.starts_with("COMMIT:") => {
            let c = &b["COMMIT:".len()..];
            let text = if rev_ok(io, repo, &format!("{c}^1")) {
                git(io, repo, &["diff", "--name-only", rel, "--diff-filter=d", &format!("{c}^1"), c])?
            } else {
                git(io, repo, &["diff-tree", "-r", "--root", "--no-commit-id", "--name-only", rel, "--diff-filter=d", c])?
            };
            out.extend(lines(&text).map(String::from));
        }
        b if b.starts_with("RANGE:") => {
            let r = &b["RANGE:".len()..];
            out.extend(lines(&git(io, repo, &["diff", "--name-only", rel, "--diff-filter=d", &format!("{r}...HEAD")])?).map(String::from));
        }
        other => return Err(tr!("Unknown source {other}", "未知的基准 {other}")),
    }
    out.sort();
    out.dedup();
    Ok(out)
}

pub struct Listing {
    pub files: Vec<String>,
    /// 找不到的提交号
    pub missing: Vec<String>,
    /// 后端仓库外的改动数（后端里没有改动时才算）
    pub outside: usize,
}

/// 基准：WORKTREE / COMMIT:<rev> / COMMITS:<a b c> / RANGE:<ref> / AUTO:<文本>
pub fn list(io: &dyn Io, repo: &str, base: &str) -> R<Listing> {
    let mut missing = Vec::new();
    let mut files = Vec::new();
    let bases: Vec<String> = match base.strip_prefix("COMMITS:") {
        Some(list) => list
            .split([' ', ','])
            .filter(|h| !h.is_empty())
            .filter_map(|h| {
                if rev_ok(io, repo, h) {
                    Some(format!("COMMIT:{h}"))
                } else {
                    missing.push(h.to_string());
                    None
                }
            })
            .collect(),
        None => vec![resolve(io, repo, base)?],
    };
    for b in &bases {
        files.extend(diff_names(io, repo, b, true)?);
    }
    // 系统生成的垃圾文件（未跟踪又没被 .gitignore 排除时会出现）不列出来
    files.retain(|f| {
        let name = f.rsplit('/').next().unwrap_or(f);
        !matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini") && !name.starts_with("._")
    });
    files.sort();
    files.dedup();
    let mut outside = 0;
    if files.is_empty() {
        for b in &bases {
            outside += diff_names(io, repo, b, false).map(|v| v.len()).unwrap_or(0);
        }
    }
    Ok(Listing { files, missing, outside })
}

/// 按文件名或路径结尾，在仓库的 git 文件（含未跟踪）里找。返回 (匹配到的文件, 找不到的名字)
pub fn match_names(io: &dyn Io, repo: &str, text: &str) -> R<(Vec<String>, Vec<String>)> {
    let mut all: Vec<String> = lines(&git(io, repo, &["ls-files"])?).map(String::from).collect();
    all.extend(lines(&git(io, repo, &["ls-files", "--others", "--exclude-standard"])?).map(String::from));
    let mut files = Vec::new();
    let mut missing = Vec::new();
    for name in text.lines().map(str::trim).filter(|n| !n.is_empty()) {
        let name = name.replace('\\', "/");
        let hits: Vec<&String> = all
            .iter()
            .filter(|f| {
                if name.contains('/') {
                    **f == name || f.ends_with(&format!("/{name}"))
                } else {
                    f.rsplit('/').next() == Some(name.as_str())
                }
            })
            .collect();
        if hits.is_empty() {
            missing.push(name);
        }
        for h in hits {
            if !files.contains(h) {
                files.push(h.clone());
            }
        }
    }
    Ok((files, missing))
}

/// 项目树里选中的文件 / 目录（相对项目根）→ (仓库, 相对仓库的文件)
pub fn expand(io: &dyn Io, selected: &[String]) -> R<(String, Vec<String>)> {
    let mut repo: Option<String> = None;
    let mut files = Vec::new();
    for sel in selected {
        // 往上找最外层的 pom.xml
        let mut d = if exists(io, sel).unwrap_or(false) { parent(sel).to_string() } else { sel.clone() };
        let mut found = None;
        loop {
            if exists(io, &join(&d, "pom.xml"))? {
                found = Some(d.clone());
            }
            if d.is_empty() {
                break;
            }
            d = parent(&d).to_string();
        }
        let r = found.ok_or_else(|| tr!("Not in a Maven project: {sel}", "所选文件不在 Maven 项目里：{sel}"))?;
        match &repo {
            None => repo = Some(r.clone()),
            Some(prev) if *prev != r => return Err(tr!("The selected files belong to different Maven projects; export them separately.", "所选文件分属不同的 Maven 项目，请分开导出")),
            _ => {}
        }
        let strip = |p: &str| -> String {
            if r.is_empty() { p.to_string() } else { p.strip_prefix(&format!("{r}/")).unwrap_or(p).to_string() }
        };
        if exists(io, sel)? {
            files.push(strip(sel));
        } else {
            for f in io.find(&format!("{}/**", sel), 5000)? {
                if let Some(rel) = to_rel(io, &f) {
                    if !rel.contains("/target/") && !rel.ends_with(".DS_Store") {
                        files.push(strip(&rel));
                    }
                }
            }
        }
    }
    files.sort();
    files.dedup();
    Ok((repo.ok_or_else(|| tr!("No files selected", "没有选中文件"))?, files))
}

/// 会进补丁的文件：main 下的 Java / 资源、webapp。测试代码、pom.xml、.gitignore、
/// IDE 配置、.DS_Store 之类都不算
pub fn exportable(f: &str) -> bool {
    let name = f.rsplit('/').next().unwrap_or(f);
    if matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini") || name.starts_with("._") {
        return false;
    }
    if f.split('/').any(|seg| matches!(seg, ".git" | ".idea" | "target" | "node_modules")) {
        return false;
    }
    let under = |marker: &str| f.split_once(marker).is_some_and(|(m, _)| m.is_empty() || m.ends_with('/'));
    under("src/main/java/")
        || under("src/main/resources/")
        || under("src/main/webapp/")
        || under("WebRoot/")
        || under("WebContent/")
}

pub struct Patch {
    pub name: String,
    pub zip: Vec<u8>,
    pub count: usize,
    /// 每个进包的文件一行
    pub log: Vec<String>,
    /// 需要用户留意的：没找到 class、跳过的文件
    pub warnings: Vec<String>,
}

/// 收集并打包。`files` 相对仓库。
pub fn build(io: &dyn Io, repo: &str, files: &[String], structure: &str, with_source: bool) -> R<Patch> {
    let prefix = prefix_of(structure)?;
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut log = Vec::new();
    let mut warnings = Vec::new();
    let mut put = |entries: &mut Vec<(String, Vec<u8>)>, path: String, data: Vec<u8>, note: &str| {
        log.push(if note.is_empty() { format!("+ {path}") } else { tr!("+ {path} ({note})", "+ {path}（{note}）") });
        entries.retain(|(p, _)| *p != path);
        entries.push((path, data));
    };
    let read_rel = |p: &str| io.read(&join(repo, p));

    for f in files {
        if let Some((module, rel)) = f.split_once("src/main/java/").filter(|(m, r)| (m.is_empty() || m.ends_with('/')) && r.ends_with(".java")) {
            if read_rel(f)?.is_none() {
                warnings.push(tr!("Skipped {f} (file not found)", "跳过 {f}（文件不存在）"));
                continue;
            }
            let dir = parent(rel);
            let cls = rel.rsplit('/').next().unwrap_or(rel).trim_end_matches(".java");
            let classes = format!("{module}target/classes");
            // 外层类，再顺着 InnerClasses 一层层找内部类、匿名类
            let mut queue = vec![join(dir, cls)];
            let mut seen: Vec<String> = Vec::new();
            let mut found = 0;
            while let Some(binary) = queue.pop() {
                if seen.contains(&binary) {
                    continue;
                }
                seen.push(binary.clone());
                let Some(bytes) = read_rel(&format!("{classes}/{binary}.class"))? else { continue };
                queue.extend(classfile::inner_classes(&bytes));
                put(&mut entries, join(prefix, &format!("{binary}.class")), bytes, "");
                found += 1;
            }
            if found == 0 {
                warnings.push(tr!("No class for {f} ({classes}/{}.class); compile in the IDE first", "没找到 {f} 的 class（{classes}/{}.class），请先在 IDE 里编译", join(dir, cls)));
            }
            if with_source {
                if let Some(src) = read_rel(f)? {
                    put(&mut entries, format!("src/{rel}"), src, &tr!("source", "源码"));
                }
            }
        } else if let Some((module, rel)) = f.split_once("src/main/java/").filter(|(m, _)| m.is_empty() || m.ends_with('/')) {
            // java 目录下的非 Java 文件（MyBatis 的 Mapper XML 常这么放）：编译时被复制进 target/classes 才算数
            match read_rel(&format!("{module}target/classes/{rel}"))? {
                Some(data) => put(&mut entries, join(prefix, rel), data, &tr!("resource", "资源")),
                None => warnings.push(tr!("Skipped {f} (not in target/classes; check that the pom copies resources from the java folder)", "跳过 {f}（target/classes 里没有，检查 pom 是否把 java 目录下的资源打进包）")),
            }
        } else if let Some((module, rel)) = f.split_once("src/main/resources/").filter(|(m, _)| m.is_empty() || m.ends_with('/')) {
            // 优先用 Maven 处理过（占位符替换后）的版本
            let built = read_rel(&format!("{module}target/classes/{rel}"))?;
            match built.or(read_rel(f)?) {
                Some(data) => put(&mut entries, join(prefix, rel), data, &tr!("resource", "资源")),
                None => warnings.push(tr!("Skipped {f} (file not found)", "跳过 {f}（文件不存在）")),
            }
        } else if let Some(rel) = ["src/main/webapp/", "WebRoot/", "WebContent/"].iter().find_map(|w| {
            f.split_once(w).filter(|(m, _)| m.is_empty() || m.ends_with('/')).map(|(_, r)| r.to_string())
        }) {
            match read_rel(f)? {
                Some(data) => put(&mut entries, rel, data, &tr!("web resource", "Web 资源")),
                None => warnings.push(tr!("Skipped {f} (file not found)", "跳过 {f}（文件不存在）")),
            }
        } else {
            warnings.push(tr!("Skipped {f}", "跳过 {f}"));
        }
    }
    entries.retain(|(p, _)| !p.ends_with(".DS_Store") && !p.rsplit('/').next().unwrap_or("").starts_with("._"));
    if entries.is_empty() {
        return Err(if warnings.is_empty() {
            tr!("Nothing was collected", "没收集到任何文件")
        } else {
            tr!("Nothing was collected:\n{}", "没收集到任何文件：\n{}", warnings.join("\n"))
        });
    }

    // 包名取结构的顶层目录（classes.zip / WEB-INF.zip），解压后先是这一层再是 com/；
    // 纯包路径，或者带了 Web 资源 / 源码时，叫 patch.zip
    let top = prefix.split('/').next().unwrap_or("");
    let all_under_top = !top.is_empty() && entries.iter().all(|(p, _)| p.starts_with(&format!("{top}/")));
    let name = if all_under_top { top.to_string() } else { "patch".to_string() };
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut zip = ZipWriter::new();
    for (p, data) in &entries {
        zip.add(p, data);
    }
    Ok(Patch { name: format!("{name}.zip"), zip: zip.finish(), count: entries.len(), log, warnings })
}
