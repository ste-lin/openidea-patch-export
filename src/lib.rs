//! PatchExport — OpenIDEA 增量补丁导出插件（Maven 项目）。
//!
//! 所有入口都弹出同一个「PatchExport」对话框，在一页里选完：来源（未提交改动 /
//! 某个提交 / 多个提交号 / 项目树选中的文件）、要导出的文件（默认全选）、目录结构、
//! 是否带源码，点「导出」后选保存位置。
//!
//! 0.8.0 起不再依赖 sh：改动列表直接调 git，class / 资源用 OpenIDEA 的接口读，
//! zip 由插件自己生成，保存用对话框自带的「另存为」。所以 Windows 装了 Git 就能用。
//! 和 MyPatcher 一样，插件读的是 IDE 已经编译好的 target/classes，导出前先编译一次。
//!
//! 入口：
//! - Git Log 里复制提交号（可多个）或改动文件名 → ⌘⌥⇧X
//! - 主工具栏按钮 / Tools 菜单 / ⇧⌘A：PatchExport: 导出增量补丁
//! - Git 分支右键：该分支最新一次提交，或 HEAD 相对该分支的改动
//! - 项目树右键：选中的文件 / 目录
//!
//! 注：OpenIDEA 插件 API（截至 1.23）没有 Git Log 提交行、改动文件列表的
//! 右键扩展点，所以用剪贴板衔接（见 l0ng-ai/openidea#10646）。
//! OpenIDEA 不显示命令返回的文字，也不显示「权限拒绝」类错误，
//! 所以结果和失败原因一律由插件自己弹通知或显示在对话框里。

#[macro_use]
pub mod i18n;
mod classfile;
pub mod patch;
mod zip;

use base64::Engine as _;
use openidea_plugin::host::{self, Project};
use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{Error, Invocation, NotificationAction, NotificationLevel, Plugin, register_plugin};
use patch::Io;

/// 文件从哪来
enum Base {
    /// 在对话框里选（默认：有未提交改动就用它，否则最近一次提交）
    Ask,
    /// 已经确定的基准（WORKTREE / COMMIT:<rev> / COMMITS:<a b> / RANGE:<ref>）
    Given(String),
    /// 项目树里选中的文件，不走 git
    Selection(Vec<String>),
    /// 剪贴板：提交号（可多个）或文件名
    Clipboard,
}

const VIEW: &str = "export";

/// 目录结构的值
const STRUCTURES: [&str; 3] = ["classes", "webinf", "package"];

/// 目录结构的说明
fn structure_label(key: &str) -> String {
    match key {
        "classes" => tr!("classes.zip, unzips to classes/com/…", "classes.zip，解压后是 classes/com/…"),
        "webinf" => tr!("WEB-INF.zip, unzips to WEB-INF/classes/com/…", "WEB-INF.zip，解压后是 WEB-INF/classes/com/…"),
        _ => tr!("patch.zip, unzips straight to com/…; web files at the root", "patch.zip，解压后直接是 com/…，Web 资源放根目录"),
    }
}

/// 对话框里等待导出的一批文件
struct Pending {
    /// 来源说明，例如「提交 a1b2c3d」
    source: String,
    /// 后端仓库（相对项目根）
    repo: String,
    files: Vec<String>,
    checked: Vec<bool>,
    /// 来源下拉（从工具栏 / Tools 打开时有）：基准标识、显示文字
    bases: Vec<(String, String)>,
    base: Option<String>,
    /// 提示（没有文件、找不到的提交号等）
    note: Option<String>,
}

impl Pending {
    /// 只列会进补丁的文件；其余（测试代码、pom.xml、.gitignore、.DS_Store…）在提示里说一声
    fn new(source: String, repo: String, files: Vec<String>, note: Option<String>) -> Self {
        let (files, skipped): (Vec<String>, Vec<String>) = files.into_iter().partition(|f| patch::exportable(f));
        let mut notes: Vec<String> = note.into_iter().collect();
        if !skipped.is_empty() {
            let names: Vec<&str> = skipped.iter().take(5).map(|f| f.rsplit('/').next().unwrap_or(f)).collect();
            let more = if skipped.len() > 5 { tr!(" and more", " 等") } else { String::new() };
            notes.push(tr!(
                "{} more changed files are not part of a patch and are hidden (test code, pom.xml, settings or system files): {}{more}",
                "另有 {} 个改动不会进补丁，已隐藏（测试代码、pom.xml、配置或系统文件）：{}{more}",
                skipped.len(),
                i18n::join(&names)
            ));
        }
        let note = (!notes.is_empty()).then(|| notes.join("\n"));
        let checked = vec![true; files.len()];
        Self { source, repo, files, checked, bases: Vec::new(), base: None, note }
    }
}

/// 导出设置（记住，下次作默认值）
struct Settings {
    structure: String,
    source: bool,
}

impl Settings {
    fn load() -> Self {
        Self {
            structure: remembered("last.structure")
                .filter(|s| STRUCTURES.contains(&s.as_str()))
                .unwrap_or_else(|| "classes".into()),
            source: remembered("last.source").is_some_and(|v| v == "yes"),
        }
    }

    fn save(&self) {
        remember("last.structure", &self.structure);
        remember("last.source", if self.source { "yes" } else { "no" });
    }
}

#[derive(Default)]
struct PatchExport {
    pending: Option<Pending>,
    /// 提交号输入框里的文字
    hashes: String,
    /// 已经打好、等页面保存的包：(文件名, 文件数, 提醒)
    built: Option<(String, usize, Vec<String>)>,
}

/// 用 OpenIDEA 宿主接口实现 [`Io`]
struct HostIo<'a> {
    project: &'a Project,
    root: String,
    task: &'a host::Task,
}

const CANCELLED: &str = "\u{0}cancelled";

impl<'a> HostIo<'a> {
    fn new(project: &'a Project, task: &'a host::Task) -> Result<Self, Error> {
        Ok(Self { project, root: project.root()?, task })
    }
}

impl Io for HostIo<'_> {
    fn git(&self, args: &[&str]) -> patch::R<String> {
        let mut cmd = host::Command::new("git");
        for a in args {
            cmd = cmd.arg(a);
        }
        let child = host::start(&cmd, Some(self.project)).map_err(error_text)?;
        child.close_stdin().map_err(error_text)?;
        let mut stdout = String::new();
        let mut stderr = String::new();
        let status = loop {
            let chunk = child.wait(500).map_err(error_text)?;
            stdout.push_str(&chunk.stdout);
            stderr.push_str(&chunk.stderr);
            if let Some(status) = chunk.status {
                break status;
            }
            if self.task.is_cancelled() {
                let _ = child.kill();
                return Err(CANCELLED.into());
            }
            self.task.report(0, None, Some(&tr!("Reading Git changes…", "读取 Git 改动…")));
        };
        if status == 0 { Ok(stdout) } else { Err(format!("git {}：{}", args.last().unwrap_or(&""), stderr.trim())) }
    }

    fn read(&self, rel: &str) -> patch::R<Option<Vec<u8>>> {
        match self.project.read_bytes(rel) {
            Ok(b) => Ok(Some(b)),
            Err(e @ Error::Denied(_)) => Err(error_text(e)),
            Err(Error::Cancelled) => Err(CANCELLED.into()),
            // 不存在，或者是个目录
            Err(_) => Ok(None),
        }
    }

    fn find(&self, glob: &str, limit: u32) -> patch::R<Vec<String>> {
        self.project.find_files(glob, limit).map_err(error_text)
    }

    fn root(&self) -> String {
        self.root.clone()
    }
}

fn to_error(e: String) -> Error {
    if e == CANCELLED { Error::Cancelled } else { Error::Failed(e) }
}

/// 剪贴板 / 输入框里的内容全是提交号（7–40 位十六进制）时，返回这些提交号
fn commit_hashes(text: &str) -> Option<Vec<String>> {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '，')
        .filter(|w| !w.is_empty())
        .collect();
    let ok = !words.is_empty()
        && words.iter().all(|w| (7..=40).contains(&w.len()) && w.chars().all(|c| c.is_ascii_hexdigit()));
    ok.then(|| {
        let mut out: Vec<String> = Vec::new();
        for w in words {
            if !out.iter().any(|o| o == w) {
                out.push(w.to_string());
            }
        }
        out
    })
}

/// 提示用户
fn tell(message: &str) {
    host::notify(NotificationLevel::Warning, "PatchExport", message);
}

/// 把基准标识翻成人话
fn describe_base(base: &str) -> String {
    let short = |r: &str| r.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/").to_string();
    match base.split_once(':') {
        Some(("COMMIT", "HEAD")) => tr!("Latest commit", "最近一次提交"),
        Some(("COMMIT", r)) if r.starts_with("refs/") => tr!("Latest commit of branch {}", "分支 {} 的最新一次提交", short(r)),
        Some(("COMMIT", r)) => tr!("Commit {}", "提交 {}", r.chars().take(10).collect::<String>()),
        Some(("COMMITS", list)) => tr!("Commits {list}", "提交 {list}"),
        Some(("RANGE", r)) => tr!("Changes of HEAD relative to branch {}", "HEAD 相对分支 {} 的改动", short(r)),
        Some(("AUTO", r)) => r.to_string(),
        _ => tr!("Uncommitted changes", "未提交的改动"),
    }
}

/// 记住的选项放在插件自己的存储里；读写失败不影响导出
fn remembered(key: &str) -> Option<String> {
    host::storage::get(key).ok().flatten()
}

fn remember(key: &str, value: &str) {
    let _ = host::storage::set(key, value);
}

fn project_of(ctx: &Invocation) -> Result<Project, Error> {
    ctx.project().ok_or_else(|| Error::Failed(tr!("No project is open", "没有打开的项目")))
}

impl PatchExport {
    /// 打开导出对话框：先算好文件，再弹出来
    fn open(&mut self, ctx: &Invocation, base: Base) -> Result<(), Error> {
        let Some(pending) = self.prepare(ctx, base)? else { return Ok(()) };
        self.pending = Some(pending);
        self.built = None;
        host::reveal_view(VIEW)?;
        // 对话框已经开着时 reveal 什么也不做，直接把新内容推过去；
        // 刚打开的对话框会在页面就绪后发 ready 再要一次
        let _ = host::post_view_message(VIEW, &self.state_json());
        Ok(())
    }

    /// 根据来源算出要导出的文件
    fn prepare(&mut self, ctx: &Invocation, base: Base) -> Result<Option<Pending>, Error> {
        let project = project_of(ctx)?;
        let task = host::begin_task("PatchExport", true);
        task.report(0, None, Some(&tr!("Reading changes…", "读取改动…")));
        let io = HostIo::new(&project, &task)?;
        let pending = match base {
            Base::Selection(paths) => {
                let rel: Vec<String> = paths.iter().filter_map(|p| patch::to_rel(&io, p)).collect();
                if rel.is_empty() {
                    tell(&tr!("No project files are selected", "没有选中项目里的文件"));
                    return Ok(None);
                }
                let (repo, files) = patch::expand(&io, &rel).map_err(to_error)?;
                let note = files.is_empty().then(|| tr!("The selected folders contain no files", "所选目录里没有文件"));
                Pending::new(tr!("{} items selected in the Project view", "项目树里选中的 {} 项", rel.len()), repo, files, note)
            }
            Base::Clipboard => {
                let text = host::read_clipboard()?.text.unwrap_or_default();
                if text.trim().is_empty() {
                    tell(&tr!(
                        "The clipboard is empty. Copy one or more commit hashes in Git Log, or select files in its changed-files list and press ⌘C / Ctrl+C, then press ⌘⌥⇧X / Ctrl+Alt+Shift+X.",
                        "剪贴板是空的。请先在 Git Log 里复制提交号（可多个），或在右侧改动文件列表里选中文件按 ⌘C，再按 ⌘⌥⇧X。"
                    ));
                    return Ok(None);
                }
                let repo = patch::locate_repo(&io).map_err(to_error)?;
                match commit_hashes(&text) {
                    Some(hashes) => {
                        self.hashes = hashes.join(" ");
                        list_base(&io, &repo, &format!("COMMITS:{}", self.hashes), Vec::new())?
                    }
                    None => {
                        let (files, missing) = patch::match_names(&io, &repo, &text).map_err(to_error)?;
                        let note = (!missing.is_empty())
                            .then(|| tr!("Not found in the backend project, skipped: {}", "这些在后端项目里找不到，已跳过：{}", i18n::join(&missing)));
                        Pending::new(tr!("Files from the clipboard", "剪贴板里的文件"), repo, files, note)
                    }
                }
            }
            Base::Given(b) => {
                let repo = patch::locate_repo(&io).map_err(to_error)?;
                list_base(&io, &repo, &b, Vec::new())?
            }
            Base::Ask => {
                let repo = patch::locate_repo(&io).map_err(to_error)?;
                let mut bases = vec![("WORKTREE".to_string(), tr!("Uncommitted changes", "未提交的改动"))];
                bases.extend(
                    patch::commits(&io, &repo)
                        .map_err(to_error)?
                        .into_iter()
                        .map(|(h, label)| (format!("COMMIT:{h}"), label)),
                );
                let mut p = list_base(&io, &repo, "WORKTREE", bases.clone())?;
                if p.files.is_empty() {
                    if let Some(key) = bases.get(1).map(|(k, _)| k.clone()) {
                        p = list_base(&io, &repo, &key, bases)?;
                    }
                }
                p
            }
        };
        Ok(Some(pending))
    }

    /// 收集文件、打包，把 zip 交给页面去「另存为」
    fn do_export(&mut self, ctx: &Invocation, settings: &Settings) -> Result<(), Error> {
        let project = project_of(ctx)?;
        let p = self.pending.as_ref().ok_or_else(|| Error::Failed(tr!("Nothing to export yet", "还没有要导出的文件")))?;
        let selected: Vec<String> =
            p.files.iter().zip(&p.checked).filter(|(_, c)| **c).map(|(f, _)| f.clone()).collect();
        if selected.is_empty() {
            return Err(Error::Failed(tr!("No files are ticked", "没有勾选任何文件")));
        }
        settings.save();
        let task = host::begin_task(&tr!("Exporting patch", "导出增量补丁"), true);
        task.report(0, None, Some(&tr!("Collecting classes and zipping…", "收集 class 并打包…")));
        let io = HostIo::new(&project, &task)?;
        let built = patch::build(&io, &p.repo, &selected, &settings.structure, settings.source).map_err(to_error)?;
        drop(task);
        let data = base64::engine::general_purpose::STANDARD.encode(&built.zip);
        let warnings = built.warnings.join("\n");
        host::post_view_message(
            VIEW,
            &format!(
                r#"{{"op":"save","name":{},"data":{},"count":{},"warnings":{}}}"#,
                js(&built.name),
                js(&data),
                built.count,
                js(&warnings)
            ),
        )?;
        self.built = Some((built.name, built.count, built.warnings));
        Ok(())
    }

    /// 对话框页面发来的消息（每行一个字段，第一行是操作）
    fn on_message(&mut self, text: &str, ctx: &Invocation) -> Result<(), Error> {
        let mut lines = text.split('\n');
        let op = lines.next().unwrap_or_default();
        match op {
            "ready" => {}
            "base" => {
                let key = lines.next().unwrap_or_default().to_string();
                let (repo, bases) = match &self.pending {
                    Some(p) => (p.repo.clone(), p.bases.clone()),
                    None => return Ok(()),
                };
                let project = project_of(ctx)?;
                let task = host::begin_task("PatchExport", true);
                let io = HostIo::new(&project, &task)?;
                self.hashes.clear();
                self.pending = Some(list_base(&io, &repo, &key, bases)?);
            }
            "hashes" => {
                let value = lines.collect::<Vec<_>>().join(" ");
                let hashes = commit_hashes(&value)
                    .ok_or_else(|| Error::Failed(tr!("Commit hashes are 7–40 hex digits, separated by spaces or commas", "提交号要是 7–40 位的十六进制，多个用空格或逗号分开")))?;
                let project = project_of(ctx)?;
                let task = host::begin_task("PatchExport", true);
                let io = HostIo::new(&project, &task)?;
                // 项目树选中的文件可能在另一个后端仓库：按提交号查时重新定位
                let (repo, bases) = match &self.pending {
                    Some(p) if !p.bases.is_empty() => (p.repo.clone(), p.bases.clone()),
                    _ => (patch::locate_repo(&io).map_err(to_error)?, Vec::new()),
                };
                self.hashes = hashes.join(" ");
                let mut p = list_base(&io, &repo, &format!("COMMITS:{}", self.hashes), Vec::new())?;
                p.bases = bases;
                self.pending = Some(p);
            }
            "clipboard" => {
                if let Some(p) = self.prepare(ctx, Base::Clipboard)? {
                    self.pending = Some(p);
                }
            }
            "commits" => {
                if let Some(p) = self.prepare(ctx, Base::Ask)? {
                    self.hashes.clear();
                    self.pending = Some(p);
                }
            }
            "export" => {
                // export / 结构 / 源码 / 勾选的序号（逗号分隔）
                let structure = lines.next().unwrap_or("classes").to_string();
                let source = lines.next() == Some("yes");
                let picked: Vec<usize> =
                    lines.next().unwrap_or_default().split(',').filter_map(|i| i.trim().parse().ok()).collect();
                if !STRUCTURES.contains(&structure.as_str()) {
                    return Err(Error::Failed(tr!("Unknown folder layout {structure}", "未知的目录结构 {structure}")));
                }
                if let Some(p) = &mut self.pending {
                    p.checked = (0..p.files.len()).map(|i| picked.contains(&i)).collect();
                }
                let busy = tr!("Collecting classes and zipping…", "收集 class 并打包…");
                let _ = host::post_view_message(VIEW, &format!(r#"{{"op":"busy","text":{}}}"#, js(&busy)));
                self.do_export(ctx, &Settings { structure, source })?;
                return Ok(());
            }
            "saved" => {
                // 页面「另存为」完成：saved / 路径
                let path = lines.next().unwrap_or_default().to_string();
                if let Some((name, count, warnings)) = self.built.take() {
                    let mut body = tr!("{count} files → {}", "{count} 个文件 → {}", if path.is_empty() { name } else { path.clone() });
                    if !warnings.is_empty() {
                        body.push_str(&tr!("\n\nNote:\n{}", "\n\n注意：\n{}", warnings.join("\n")));
                    }
                    let level = if warnings.is_empty() { NotificationLevel::Info } else { NotificationLevel::Warning };
                    let title = tr!("Patch exported", "增量补丁已导出");
                    // 对话框随后就关了：通知发到项目窗口，不跟着对话框消失
                    // 「打开所在文件夹」按钮：运行本插件的 reveal-export 命令，参数是保存路径
                    let actions: Vec<NotificationAction> = if path.is_empty() {
                        Vec::new()
                    } else {
                        remember("last.path", &path);
                        let mut a = NotificationAction::new(tr!("Show in Folder", "打开所在文件夹"), "reveal-export");
                        a.argument = Some(path.clone());
                        vec![a]
                    };
                    let shown = project_of(ctx).and_then(|p| p.notify(level, &title, &body, &actions));
                    if shown.is_err() && host::notify_with_actions(level, &title, &body, &actions).is_err() {
                        host::notify(level, &title, &body);
                    }
                }
                let _ = host::post_view_message(VIEW, r#"{"op":"done"}"#);
                return Ok(());
            }
            _ => return Ok(()),
        }
        let _ = host::post_view_message(VIEW, &self.state_json());
        Ok(())
    }

    /// 给对话框页面的完整状态
    fn state_json(&self) -> String {
        let settings = Settings::load();
        let mut out = String::from(r#"{"op":"state""#);
        let mut field = |k: &str, v: String| out.push_str(&format!(",\"{k}\":{v}"));
        let list = |items: Vec<String>| format!("[{}]", items.join(","));
        if let Some(p) = &self.pending {
            field("source", js(&p.source));
            field("bases", list(p.bases.iter().map(|(k, l)| format!(r#"{{"key":{},"label":{}}}"#, js(k), js(l))).collect()));
            field("base", p.base.as_deref().map_or("null".into(), js));
            field("note", p.note.as_deref().map_or("null".into(), js));
            field("files", list(p.files.iter().map(|f| js(f)).collect()));
            field("checked", list(p.checked.iter().map(|c| c.to_string()).collect()));
        } else {
            field("files", "[]".into());
        }
        field("hashes", js(&self.hashes));
        field("structures", list(STRUCTURES.iter().map(|k| format!(r#"{{"key":{},"label":{}}}"#, js(k), js(&structure_label(k)))).collect()));
        field("lang", js(i18n::lang()));
        field("settings", format!(r#"{{"structure":{},"source":{}}}"#, js(&settings.structure), settings.source));
        out.push('}');
        out
    }
}

/// 按基准列改动文件，带上提示
fn list_base(io: &dyn Io, repo: &str, base: &str, bases: Vec<(String, String)>) -> Result<Pending, Error> {
    let listing = patch::list(io, repo, base).map_err(to_error)?;
    let what = describe_base(base);
    let repo_dir = if repo.is_empty() { tr!("(project root)", "项目根目录") } else { repo.to_string() };
    let mut notes = Vec::new();
    if !listing.missing.is_empty() {
        notes.push(tr!("These commits are not in the backend repository {repo_dir}: {}", "这些提交号在后端仓库 {repo_dir} 里找不到：{}", i18n::join(&listing.missing)));
    }
    if listing.files.is_empty() {
        notes.push(if listing.outside > 0 && listing.missing.is_empty() {
            tr!("{what}: no files changed in the backend Maven project {repo_dir} ({} changes are outside it, e.g. frontend).", "{what}没有改到后端 Maven 项目 {repo_dir} 里的文件（有 {} 个改动在它外面，比如前端）。", listing.outside)
        } else {
            tr!("{what}: no changed files in the backend Maven project {repo_dir} (deleted files are not counted).", "{what}在后端 Maven 项目 {repo_dir} 里没有改动文件（已删除的文件不算）。")
        });
    }
    let note = (!notes.is_empty()).then(|| notes.join("\n"));
    let mut p = Pending::new(what, repo.to_string(), listing.files, note);
    if !bases.is_empty() {
        p.bases = bases;
        p.base = Some(base.to_string());
    }
    Ok(p)
}

fn js(s: &str) -> String {
    format!("\"{}\"", openidea_plugin::text::escape_json(s))
}

/// 借用 OpenIDEA 自带的「在 Finder / 资源管理器中显示」，Mac 和 Windows 都能用（需要可选权限 ide.commands）
fn reveal_export(arg: Option<&str>) -> Result<(), Error> {
    let path = arg.map(str::to_string).filter(|p| !p.is_empty()).or_else(|| remembered("last.path"));
    let Some(path) = path else {
        tell(&tr!("Nothing has been exported yet", "还没有导出过补丁"));
        return Ok(());
    };
    match host::execute_command("project.revealInFinder", Some(&path)) {
        Ok(_) => Ok(()),
        Err(Error::Denied(_)) => {
            tell(&tr!(
                "To open the folder, allow the optional permission ide.commands in Settings › Plugins › PatchExport › Review Permissions.\n\nThe patch is at: {path}",
                "要打开所在文件夹，请在 Settings › Plugins › PatchExport › Review Permissions 里允许可选权限 ide.commands。\n\n补丁位置：{path}"
            ));
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// 失败原因由插件自己弹通知（IDE 对「权限拒绝」类错误不弹）
fn report(result: Result<(), Error>) {
    match result {
        Ok(()) | Err(Error::Cancelled) => {}
        Err(e) => host::notify(NotificationLevel::Error, &tr!("PatchExport failed", "PatchExport 出错"), &error_text(e)),
    }
}

fn error_text(e: Error) -> String {
    match e {
        Error::Denied(what) => tr!(
            "Permission denied ({what}). Open Settings › Plugins › PatchExport, click Review Permissions and allow them, \
             and make sure the project is trusted (not in Restricted Mode).",
            "权限不足（{what}）。请到 Settings › Plugins › PatchExport 点 Review Permissions 授权，\
             并确认当前项目已信任（不在 Restricted Mode）。"
        ),
        other => {
            let text = other.to_string();
            if text.contains("process:git") && text.contains("not found on PATH") {
                tr!(
                    "Git was not found. Install Git (on Windows: Git for Windows), then in Settings › Plugins › PatchExport \
                     clear and re-select process:git, or pick the git program for it (on Windows usually \
                     C:\\Program Files\\Git\\cmd\\git.exe).",
                    "找不到 git。请安装 Git（Windows：Git for Windows），然后在 Settings › Plugins › PatchExport \
                     里取消再重新勾选 process:git，或者直接为它选择 git 程序（Windows 一般是 \
                     C:\\Program Files\\Git\\cmd\\git.exe）。"
                )
            } else {
                text
            }
        }
    }
}

impl Plugin for PatchExport {
    fn run_command(&mut self, id: &str, ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
        i18n::set_locale(&host::locale());
        let branch_ref = || {
            ctx.git_action_context()
                .and_then(|c| c.branch)
                .map(|b| b.full_ref)
                .ok_or_else(|| Error::Failed(tr!("Could not get the selected branch", "没有拿到所选分支")))
        };
        let result = match id {
            "export" => self.open(ctx, Base::Ask),
            "export-clipboard" => self.open(ctx, Base::Clipboard),
            // Git 分支右键：当前 HEAD 相对该分支的改动
            "export-from-branch" => branch_ref().and_then(|r| self.open(ctx, Base::Given(format!("RANGE:{r}")))),
            // Git 分支右键：该分支最新一次提交的文件
            "export-branch-tip" => branch_ref().and_then(|r| self.open(ctx, Base::Given(format!("COMMIT:{r}")))),
            // 项目树右键：选中的文件 / 目录
            "export-selected" => self.open(ctx, Base::Selection(ctx.selected_paths())),
            // 通知上的「打开所在文件夹」，或命令面板：在 Finder / 资源管理器里选中导出的 zip
            "reveal-export" => reveal_export(_arg),
            _ => return Err(Error::NotFound(format!("command {id}"))),
        };
        report(result);
        Ok(None)
    }
}

impl Views for PatchExport {
    fn render(&mut self, _view: &str, _viewport: Option<Viewport>, _ctx: &Invocation) -> Result<View, Error> {
        Ok(View::message("PatchExport"))
    }

    fn handle(&mut self, _view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        i18n::set_locale(&host::locale());
        if event.closed() {
            self.pending = None;
            self.built = None;
            self.hashes.clear();
            return Ok(());
        }
        let ViewEvent::Message(text) = event else { return Ok(()) };
        if let Err(e) = self.on_message(&text, ctx) {
            if matches!(e, Error::Cancelled) {
                let _ = host::post_view_message(VIEW, r#"{"op":"idle"}"#);
                return Ok(());
            }
            let message = error_text(e);
            // 优先在对话框里显示；对话框已关就弹通知
            if host::post_view_message(VIEW, &format!(r#"{{"op":"error","message":{}}}"#, js(&message))).is_err() {
                host::notify(NotificationLevel::Error, &tr!("PatchExport failed", "PatchExport 出错"), &message);
            }
        }
        Ok(())
    }
}

register_plugin!(PatchExport, views);
