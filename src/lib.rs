//! PatchExport — OpenIDEA 增量补丁导出插件（Maven 项目）。
//!
//! 交互参考 IDEA 的 MyPatcher：
//! 1. 选基准：未提交改动 / 最近一次提交 / 从提交记录里选一条 / 手动输入；
//!    或在 Git 分支上右键：导出该分支最新一次提交的文件，或该分支到 HEAD 的改动；
//!    或在项目树里选中文件/目录右键直接导出
//! 2. 勾选要导出的改动文件（多选列表）
//! 3. 选包路径结构：`classes/…`（默认）/ `WEB-INF/classes/…` / 纯包路径
//! 4. 选是否压缩成 zip、是否附带 .java 源码（都会记住上次的选择）
//! 5. 选输出目录，编译并收集 class + 资源 + webapp 文件，弹通知告知结果
//!
//! 注：OpenIDEA 插件 API（截至 1.23）没有「Git 提交记录右键」菜单扩展点，
//! 只有分支相关的 `git.branch.context` / `git.branches.popup`。所以
//! 「导出某次提交」放在分支右键（该分支最新一次提交）和命令里的提交列表。

use openidea_plugin::host::{self, Project};
use openidea_plugin::{
    Error, Invocation, NotificationAction, NotificationLevel, PickItem, Plugin, register_plugin,
};

const EXPORT_SCRIPT: &str = include_str!("export.sh");

/// 基准
enum Base {
    /// 让用户在弹窗里选
    Ask,
    /// 已经确定（WORKTREE / COMMIT:<rev> / RANGE:<ref> / AUTO:<文本>）
    Given(String),
    /// 项目树里选中的文件，不走 git
    Selection(Vec<String>),
}

#[derive(Default)]
struct PatchExport;

/// 提示用户并结束本次命令。命令的返回文字 IDE 不会显示，所以要用通知。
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
        Some(("COMMIT", r)) => format!("提交 {}", &r[..r.len().min(10)]),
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

impl PatchExport {
    /// 跑内置脚本到结束。用 `host::start` 而不是 `run_process`：
    /// 一次调用最多 60 秒，Maven 编译可能更久；这里每秒检查一次取消并
    /// 汇报进度，这样时限会续上，取消按钮也能真的停掉进程。
    fn run_script(
        &self,
        project: &Project,
        args: &[&str],
        stdin: Option<&str>,
        repo: Option<&str>,
        task: Option<&host::Task>,
    ) -> Result<String, Error> {
        let mut cmd = host::Command::new("sh").arg("-c").arg(EXPORT_SCRIPT).arg("patch-export");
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
            let chunk = child.wait(1000)?;
            stdout.push_str(&chunk.stdout);
            stderr.push_str(&chunk.stderr);
            if let Some(status) = chunk.status {
                break status;
            }
            if let Some(task) = task {
                if task.is_cancelled() {
                    let _ = child.kill();
                    return Err(Error::Cancelled);
                }
                let last = stdout.lines().last().unwrap_or("处理中…");
                task.report(0, None, Some(last));
            }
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

    fn export(&self, ctx: &Invocation, base: Base) -> Result<Option<String>, Error> {
        let project = ctx
            .project()
            .ok_or_else(|| Error::Failed("没有打开的项目".into()))?;

        // 1. 要导出的文件
        let (selected, repo) = match base {
            Base::Selection(paths) => {
                if paths.is_empty() {
                    return tell("没有选中文件");
                }
                let out =
                    self.run_script(&project, &["expand"], Some(&paths.join("\n")), None, None)?;
                let mut lines = out.lines();
                let repo = lines
                    .next()
                    .and_then(|l| l.strip_prefix("REPO="))
                    .map(str::to_string)
                    .ok_or_else(|| Error::Failed("没找到所选文件所在的 Maven 项目".into()))?;
                let files: Vec<String> =
                    lines.filter(|l| !l.is_empty()).map(str::to_string).collect();
                if files.is_empty() {
                    return tell("所选目录里没有文件");
                }
                (files, Some(repo))
            }
            other => {
                let base = match other {
                    Base::Given(b) => b,
                    _ => match self.pick_base(&project)? {
                        Some(b) => b,
                        None => return Ok(None),
                    },
                };
                let list = self.run_script(&project, &["list", &base], None, None, None)?;
                let mut repo_dir = String::new();
                let mut outside = 0usize;
                let mut files: Vec<PickItem> = Vec::new();
                for line in list.lines().filter(|l| !l.is_empty()) {
                    if let Some(r) = line.strip_prefix("REPO=") {
                        repo_dir = r.to_string();
                    } else if let Some(n) = line.strip_prefix("OUTSIDE=") {
                        outside = n.trim().parse().unwrap_or(0);
                    } else {
                        files.push(PickItem::new(line, line));
                    }
                }
                if files.is_empty() {
                    let what = describe_base(&base);
                    return tell(&if outside > 0 {
                        format!(
                            "{what}没有改到后端 Maven 项目 {repo_dir} 里的文件（有 {outside} 个改动在它外面，比如前端），没有可导出的内容。"
                        )
                    } else {
                        format!("{what}在后端 Maven 项目 {repo_dir} 里没有改动文件（已删除的文件不算）。")
                    });
                }
                let Some(selected) = host::pick_many("勾选要导出的文件", &files)? else {
                    return Ok(None);
                };
                if selected.is_empty() {
                    return tell("没有勾选任何文件");
                }
                (selected, None)
            }
        };

        // 2. 包路径结构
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

        // 3. 是否压缩（用两个明确的选项，避免「取消」被误解成中止）
        let zips = last_first(
            vec![
                PickItem::new("yes", "压缩成 zip")
                    .description("自动排除 .DS_Store / __MACOSX 等 macOS 系统文件"),
                PickItem::new("no", "只导出文件夹，不压缩"),
            ],
            "last.zip",
        );
        let Some(do_zip) = host::pick("压缩成 zip？", &zips)? else {
            return Ok(None);
        };

        // 4. 是否附带源码（MyPatcher 的「导出源码」）
        let sources = last_first(
            vec![
                PickItem::new("no", "只导出 class 和资源"),
                PickItem::new("yes", "同时导出 .java 源码").description("放在补丁的 src/ 目录下"),
            ],
            "last.source",
        );
        let Some(with_source) = host::pick("是否附带源码？", &sources)? else {
            return Ok(None);
        };

        // 5. 输出目录（默认上次的目录）
        let root = project.root().unwrap_or_else(|_| ".".into());
        let initial = remembered("last.outdir").unwrap_or(root);
        let Some(outdir) = host::pick_directory("选择补丁输出目录", Some(&initial))? else {
            return Ok(None);
        };
        remember("last.structure", &structure);
        remember("last.zip", &do_zip);
        remember("last.source", &with_source);
        remember("last.outdir", &outdir);

        // 6. 编译 + 收集（长任务：每秒续一次时限，可取消）
        let task = host::begin_task("导出增量补丁", true);
        task.report(0, None, Some("Maven 编译并收集 class…"));
        let stdin = selected.join("\n");
        let summary = self.run_script(
            &project,
            &["export", &structure, &do_zip, &outdir, &with_source],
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
                // 通知带按钮：点击在 Finder（macOS）/ 资源管理器（Windows）中定位 zip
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
            // Git 分支右键：导出当前 HEAD 相对该分支的改动
            "export-from-branch" => self.export(ctx, Base::Given(format!("RANGE:{}", branch_ref()?))),
            // Git 分支右键：导出该分支最新一次提交的文件
            "export-branch-tip" => self.export(ctx, Base::Given(format!("COMMIT:{}", branch_ref()?))),
            // 项目树右键：导出选中的文件 / 目录
            "export-selected" => self.export(ctx, Base::Selection(ctx.selected_paths())),
            // 通知按钮回调：在 Finder / 资源管理器中定位导出的文件
            "reveal-result" => {
                let project = ctx
                    .project()
                    .ok_or_else(|| Error::Failed("没有打开的项目".into()))?;
                let path = arg.ok_or_else(|| Error::Failed("没有要定位的文件".into()))?;
                self.run_script(&project, &["reveal", path], None, None, None)?;
                Ok(None)
            }
            _ => Err(Error::NotFound(format!("command {id}"))),
        };
        // IDE 对「权限不足」类错误不弹通知（它以为会有授权弹窗），
        // 换成普通错误，让用户看得到原因
        // 所以失败原因一律由插件自己弹通知，不依赖 IDE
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
