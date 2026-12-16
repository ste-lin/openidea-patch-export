//! PatchExport — OpenIDEA 增量补丁导出插件（Maven 项目）。
//!
//! 入口：
//! - Git Log 里多选改动文件 → ⌘C → ⌘⌥⇧X：导出剪贴板里的这些文件
//! - Git 分支右键：导出该分支最新一次提交的文件，或 HEAD 相对该分支的改动
//! - 项目树右键：导出选中的文件 / 目录
//! - Tools 菜单 / ⇧⌘A：选基准（未提交改动、最近提交、提交列表、手动输入）
//!
//! 之后：确认文件（默认全部）→ 沿用上次设置或重新选择（目录结构、zip、源码、
//! 输出目录）→ Maven 编译、收集 class / 资源 / webapp 文件 → 通知结果。
//!
//! 注：OpenIDEA 插件 API（截至 1.23）没有 Git Log 提交行、改动文件列表的
//! 右键扩展点，所以用剪贴板衔接（见 l0ng-ai/openidea#10646）。
//! OpenIDEA 不显示命令返回的文字，也不显示「权限拒绝」类错误，
//! 所以结果和失败原因一律由插件自己弹通知。

use openidea_plugin::host::{self, Project};
use openidea_plugin::{
    Error, Invocation, NotificationAction, NotificationLevel, PickItem, Plugin, register_plugin,
};

const EXPORT_SCRIPT: &str = include_str!("export.sh");

/// 文件从哪来
enum Base {
    /// 让用户在弹窗里选基准
    Ask,
    /// 已经确定的基准（WORKTREE / COMMIT:<rev> / RANGE:<ref> / AUTO:<文本>）
    Given(String),
    /// 项目树里选中的文件，不走 git
    Selection(Vec<String>),
    /// 剪贴板里的文件名（Git Log 改动列表 ⌘C）
    Clipboard,
}

/// 拼回脚本：第一个参数是段数，随后是各段，再后面是给脚本的参数
const BOOTSTRAP: &str = r#"n=$1; shift; s=; while [ "$n" -gt 0 ]; do s="$s$1"; shift; n=$((n-1)); done; eval "$s""#;

/// 按字节切段，不切断 UTF-8 字符
fn script_chunks(script: &str, max: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = script;
    while !rest.is_empty() {
        let mut end = rest.len().min(max);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        out.push(&rest[..end]);
        rest = &rest[end..];
    }
    out
}

#[derive(Default)]
struct PatchExport;

/// 导出设置
struct Settings {
    structure: String,
    zip: String,
    source: String,
    outdir: String,
}

impl Settings {
    fn load() -> Option<Self> {
        Some(Self {
            structure: remembered("last.structure")?,
            zip: remembered("last.zip")?,
            source: remembered("last.source")?,
            outdir: remembered("last.outdir")?,
        })
    }

    fn save(&self) {
        remember("last.structure", &self.structure);
        remember("last.zip", &self.zip);
        remember("last.source", &self.source);
        remember("last.outdir", &self.outdir);
    }

    fn summary(&self) -> String {
        let structure = match self.structure.as_str() {
            "webinf" => "WEB-INF/classes",
            "package" => "纯包路径",
            _ => "classes",
        };
        let zip = if self.zip == "yes" { "zip" } else { "文件夹" };
        let source = if self.source == "yes" { "，带源码" } else { "" };
        format!("{structure}，{zip}{source}，输出到 {}", self.outdir)
    }
}

/// 提示用户并结束本次命令。
fn tell(message: &str) -> Result<Option<String>, Error> {
    host::notify(NotificationLevel::Warning, "PatchExport", message);
    Ok(None)
}

/// 把基准标识翻成人话，用在提示里
fn describe_base(base: &str) -> String {
    let short = |r: &str| {
        r.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/").to_string()
    };
    match base.split_once(':') {
        Some(("COMMIT", "HEAD")) => "最近一次提交".into(),
        Some(("COMMIT", r)) if r.starts_with("refs/") => format!("分支 {} 的最新一次提交", short(r)),
        Some(("COMMIT", r)) => format!("提交 {}", r.chars().take(10).collect::<String>()),
        Some(("RANGE", r)) => format!("HEAD 相对分支 {} 的改动", short(r)),
        Some(("AUTO", r)) => r.to_string(),
        _ => "未提交的改动".into(),
    }
}

/// 记住的选项放在插件自己的存储里；读写失败不影响导出
fn remembered(key: &str) -> Option<String> {
    host::storage::get(key).ok().flatten()
}

fn remember(key: &str, value: &str) {
    let _ = host::storage::set(key, value);
}

/// 把上次选的那项挪到最前面，并标注「上次选择」，回车即可沿用
fn last_first(items: Vec<PickItem>, key: &str) -> Vec<PickItem> {
    let Some(last) = remembered(key) else { return items };
    let (mut first, rest): (Vec<_>, Vec<_>) = items.into_iter().partition(|i| i.key == last);
    for item in &mut first {
        item.description = Some("上次选择".into());
    }
    first.extend(rest);
    first
}

/// 脚本输出里的 `REPO=` 行和文件行
fn split_repo(out: &str) -> (Option<String>, Vec<String>) {
    let mut repo = None;
    let mut rest = Vec::new();
    for line in out.lines().filter(|l| !l.is_empty()) {
        match line.strip_prefix("REPO=") {
            Some(r) => repo = Some(r.to_string()),
            None => rest.push(line.to_string()),
        }
    }
    (repo, rest)
}

impl PatchExport {
    /// 跑内置脚本到结束。用 `host::start` 而不是 `run_process`：
    /// 一次调用默认只有 5 秒，开着任务时 60 秒且每次汇报都会续上；
    /// 每秒汇报一次进度，取消按钮也能真的停掉进程。
    fn run_script(
        &self,
        project: &Project,
        args: &[&str],
        stdin: Option<&str>,
        repo: Option<&str>,
        task: Option<&host::Task>,
    ) -> Result<String, Error> {
        let local;
        let task = match task {
            Some(t) => t,
            None => {
                local = host::begin_task("PatchExport", true);
                local.report(0, None, Some("读取 Git 改动…"));
                &local
            }
        };
        // OpenIDEA 限制每个进程参数最多 4096 字节，脚本比这大：切成几段传进去，
        // 由一小段引导代码拼回来再 eval，后面的参数照常给脚本用
        let chunks = script_chunks(EXPORT_SCRIPT, 4000);
        let mut cmd = host::Command::new("sh")
            .arg("-c")
            .arg(BOOTSTRAP)
            .arg("patch-export")
            .arg(&chunks.len().to_string());
        for c in &chunks {
            cmd = cmd.arg(c);
        }
        for a in args {
            cmd = cmd.arg(a);
        }
        if let Some(repo) = repo {
            cmd.env.push(("PATCH_REPO".into(), repo.into()));
        }
        let child = host::start(&cmd, Some(project))?;
        if let Some(text) = stdin {
            child.write(text)?;
        }
        child.close_stdin()?;

        let mut stdout = String::new();
        let mut stderr = String::new();
        let status = loop {
            let chunk = child.wait(500)?;
            stdout.push_str(&chunk.stdout);
            stderr.push_str(&chunk.stderr);
            if let Some(status) = chunk.status {
                break status;
            }
            if task.is_cancelled() {
                let _ = child.kill();
                return Err(Error::Cancelled);
            }
            let last = stdout.lines().last().unwrap_or("处理中…");
            task.report(0, None, Some(last));
        };
        if status == 0 {
            Ok(stdout)
        } else {
            let detail = format!("{}\n{}", stdout.trim(), stderr.trim());
            Err(Error::Failed(detail.trim().to_string()))
        }
    }

    /// 选基准提交。返回脚本用的基准标识。
    fn pick_base(&self, project: &Project) -> Result<Option<String>, Error> {
        let items = vec![
            PickItem::new("WORKTREE", "未提交的改动"),
            PickItem::new("COMMIT:HEAD", "最近一次提交"),
            PickItem::new("PICK_COMMIT", "从提交记录里选一条…"),
            PickItem::new("INPUT", "手动输入 commit / 分支名…")
                .description("分支名：导出当前 HEAD 相对它的改动；commit：导出这一个提交的改动"),
        ];
        let Some(choice) = host::pick("导出增量补丁 — 选基准", &items)? else {
            return Ok(None);
        };
        match choice.as_str() {
            "PICK_COMMIT" => {
                let log = self.run_script(project, &["commits"], None, None, None)?;
                let commits: Vec<PickItem> = log
                    .lines()
                    .filter_map(|line| {
                        let (hash, label) = line.split_once('\t')?;
                        Some(PickItem::new(&format!("COMMIT:{hash}"), label))
                    })
                    .collect();
                if commits.is_empty() {
                    return Err(Error::Failed("没有提交记录".into()));
                }
                host::pick("选一条提交（导出它的改动）", &commits)
            }
            "INPUT" => Ok(host::input("输入 commit hash 或分支名", None)?
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!("AUTO:{}", s.trim()))),
            other => Ok(Some(other.to_string())),
        }
    }

    /// 改动列表：默认全部导出，也可以挑选
    fn confirm_files(&self, title: &str, files: Vec<String>) -> Result<Option<Vec<String>>, Error> {
        let n = files.len();
        let preview: Vec<&str> = files
            .iter()
            .take(3)
            .map(|f| f.rsplit('/').next().unwrap_or(f))
            .collect();
        let more = if n > 3 { format!(" 等 {n} 个") } else { String::new() };
        let choices = vec![
            PickItem::new("all", &format!("全部导出（{n} 个文件）"))
                .description(&format!("{}{more}", preview.join("、"))),
            PickItem::new("pick", "挑选文件…"),
        ];
        match host::pick(title, &choices)?.as_deref() {
            Some("all") => Ok(Some(files)),
            Some(_) => {
                let items: Vec<PickItem> = files.iter().map(|f| PickItem::new(f, f)).collect();
                host::pick_many("勾选要导出的文件", &items)
            }
            None => Ok(None),
        }
    }

    /// 导出设置：有上次的设置就一键沿用
    fn settings(&self, project: &Project) -> Result<Option<Settings>, Error> {
        if let Some(last) = Settings::load() {
            let choices = vec![
                PickItem::new("last", "按上次设置导出").description(&last.summary()),
                PickItem::new("change", "修改设置…"),
            ];
            match host::pick("导出设置", &choices)?.as_deref() {
                Some("last") => return Ok(Some(last)),
                Some(_) => {}
                None => return Ok(None),
            }
        }

        let structures = last_first(
            vec![
                PickItem::new("classes", "classes/com/…（从 classes 开始）"),
                PickItem::new("webinf", "WEB-INF/classes/com/…"),
                PickItem::new("package", "com/…（纯包路径）"),
            ],
            "last.structure",
        );
        let Some(structure) = host::pick("补丁包目录结构", &structures)? else {
            return Ok(None);
        };
        let zips = last_first(
            vec![
                PickItem::new("yes", "压缩成 zip")
                    .description("自动排除 .DS_Store / __MACOSX 等 macOS 系统文件"),
                PickItem::new("no", "只导出文件夹，不压缩"),
            ],
            "last.zip",
        );
        let Some(zip) = host::pick("压缩成 zip？", &zips)? else {
            return Ok(None);
        };
        let sources = last_first(
            vec![
                PickItem::new("no", "只导出 class 和资源"),
                PickItem::new("yes", "同时导出 .java 源码").description("放在补丁的 src/ 目录下"),
            ],
            "last.source",
        );
        let Some(source) = host::pick("是否附带源码？", &sources)? else {
            return Ok(None);
        };
        let root = project.root().unwrap_or_else(|_| ".".into());
        let initial = remembered("last.outdir").unwrap_or(root);
        let Some(outdir) = host::pick_directory("选择补丁输出目录", Some(&initial))? else {
            return Ok(None);
        };
        Ok(Some(Settings { structure, zip, source, outdir }))
    }

    fn export(&self, ctx: &Invocation, base: Base) -> Result<Option<String>, Error> {
        let project = ctx
            .project()
            .ok_or_else(|| Error::Failed("没有打开的项目".into()))?;

        // 1. 要导出的文件
        let (files, repo, title) = match base {
            Base::Selection(paths) => {
                if paths.is_empty() {
                    return tell("没有选中文件");
                }
                let out =
                    self.run_script(&project, &["expand"], Some(&paths.join("\n")), None, None)?;
                let (repo, files) = split_repo(&out);
                let repo = repo.ok_or_else(|| Error::Failed("没找到所选文件所在的 Maven 项目".into()))?;
                if files.is_empty() {
                    return tell("所选目录里没有文件");
                }
                (files, Some(repo), "导出选中的文件".to_string())
            }
            Base::Clipboard => {
                let text = host::read_clipboard()?.text.unwrap_or_default();
                if text.trim().is_empty() {
                    return tell(
                        "剪贴板里没有文件名。请先在 Git Log 右侧的改动文件列表里选中文件，按 ⌘C 复制，再按 ⌘⌥⇧X。",
                    );
                }
                let out = self.run_script(&project, &["match"], Some(&text), None, None)?;
                let (repo, lines) = split_repo(&out);
                let (missing, files): (Vec<String>, Vec<String>) =
                    lines.into_iter().partition(|l| l.starts_with("MISSING="));
                let missing: Vec<&str> =
                    missing.iter().map(|m| m.trim_start_matches("MISSING=")).collect();
                if files.is_empty() {
                    return tell(&format!(
                        "剪贴板里的内容在后端 Maven 项目 {} 里找不到对应文件：{}",
                        repo.unwrap_or_default(),
                        missing.join("、")
                    ));
                }
                if !missing.is_empty() {
                    host::notify(
                        NotificationLevel::Info,
                        "PatchExport",
                        &format!("这些在后端项目里找不到，已跳过：{}", missing.join("、")),
                    );
                }
                (files, repo, "导出剪贴板中的文件".to_string())
            }
            other => {
                let base = match other {
                    Base::Given(b) => b,
                    _ => match self.pick_base(&project)? {
                        Some(b) => b,
                        None => return Ok(None),
                    },
                };
                let out = self.run_script(&project, &["list", &base], None, None, None)?;
                let (repo, lines) = split_repo(&out);
                let mut outside = 0usize;
                let mut files = Vec::new();
                for line in lines {
                    match line.strip_prefix("OUTSIDE=") {
                        Some(n) => outside = n.trim().parse().unwrap_or(0),
                        None => files.push(line),
                    }
                }
                let what = describe_base(&base);
                let repo_dir = repo.unwrap_or_default();
                if files.is_empty() {
                    return tell(&if outside > 0 {
                        format!(
                            "{what}没有改到后端 Maven 项目 {repo_dir} 里的文件（有 {outside} 个改动在它外面，比如前端），没有可导出的内容。"
                        )
                    } else {
                        format!("{what}在后端 Maven 项目 {repo_dir} 里没有改动文件（已删除的文件不算）。")
                    });
                }
                (files, None, format!("导出{what}"))
            }
        };

        // 2. 确认文件（默认全部）
        let Some(selected) = self.confirm_files(&title, files)? else {
            return Ok(None);
        };
        if selected.is_empty() {
            return tell("没有勾选任何文件");
        }

        // 3. 设置（可一键沿用上次）
        let Some(settings) = self.settings(&project)? else {
            return Ok(None);
        };
        settings.save();

        // 4. 编译 + 收集（长任务：可取消）
        let task = host::begin_task("导出增量补丁", true);
        task.report(0, None, Some("Maven 编译并收集 class…"));
        let stdin = selected.join("\n");
        let summary = self.run_script(
            &project,
            &["export", &settings.structure, &settings.zip, &settings.outdir, &settings.source],
            Some(&stdin),
            repo.as_deref(),
            Some(&task),
        )?;
        drop(task);

        // 脚本最后一行 RESULT_PATH=<路径>，用于通知按钮定位文件
        let (result_path, body) = match summary.rsplit_once("RESULT_PATH=") {
            Some((before, path)) => (Some(path.trim().to_string()), before.trim().to_string()),
            None => (None, summary.trim().to_string()),
        };
        match &result_path {
            Some(path) => {
                let action = NotificationAction::new("在文件管理器中显示", "reveal-result")
                    .argument(path.clone());
                let _ = host::notify_with_actions(
                    NotificationLevel::Info,
                    "增量补丁已导出",
                    &body,
                    &[action],
                );
            }
            None => host::notify(NotificationLevel::Info, "增量补丁已导出", &body),
        }
        Ok(Some(body))
    }
}

impl Plugin for PatchExport {
    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        let branch_ref = || {
            ctx.git_action_context()
                .and_then(|c| c.branch)
                .map(|b| b.full_ref)
                .ok_or_else(|| Error::Failed("没有拿到所选分支".into()))
        };
        let result = match id {
            "export" => self.export(ctx, Base::Ask),
            "export-clipboard" => self.export(ctx, Base::Clipboard),
            // Git 分支右键：导出当前 HEAD 相对该分支的改动
            "export-from-branch" => branch_ref().and_then(|r| self.export(ctx, Base::Given(format!("RANGE:{r}")))),
            // Git 分支右键：导出该分支最新一次提交的文件
            "export-branch-tip" => branch_ref().and_then(|r| self.export(ctx, Base::Given(format!("COMMIT:{r}")))),
            // 项目树右键：导出选中的文件 / 目录
            "export-selected" => self.export(ctx, Base::Selection(ctx.selected_paths())),
            // 通知按钮回调：在 Finder / 资源管理器中定位导出的文件
            "reveal-result" => (|| {
                let project = ctx
                    .project()
                    .ok_or_else(|| Error::Failed("没有打开的项目".into()))?;
                let path = arg.ok_or_else(|| Error::Failed("没有要定位的文件".into()))?;
                self.run_script(&project, &["reveal", path], None, None, None)?;
                Ok(None)
            })(),
            _ => Err(Error::NotFound(format!("command {id}"))),
        };
        // IDE 对「权限拒绝」类错误不弹通知，失败原因一律由插件自己弹
        match result {
            Ok(v) => Ok(v),
            Err(Error::Cancelled) => Ok(None),
            Err(e) => {
                let message = match e {
                    Error::Denied(what) => format!(
                        "权限不足（{what}）。请到 Settings › Plugins › PatchExport 点 Review Permissions 授权，\
                         并确认当前项目已信任（不在 Restricted Mode）。"
                    ),
                    other => other.to_string(),
                };
                host::notify(NotificationLevel::Error, "PatchExport 导出失败", &message);
                Ok(None)
            }
        }
    }
}

register_plugin!(PatchExport);
