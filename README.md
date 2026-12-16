# PatchExport — OpenIDEA 增量补丁导出插件（Maven）

类似 IDEA 的 MyPatcher：选基准、勾选改动文件、选包路径结构、确认是否
压缩，把改动的 `.class`（含内部类）、资源文件和 webapp 文件打包成增量补丁。

## 入口

- **Git Log 里导出某次提交的部分文件（推荐）**：在 Git Log 选中提交，右侧改动文件列表里
  多选文件（⇧/⌘ 点选），按 `⌘C` 复制，再按 **`⌘⌥⇧X`**（Windows/Linux：`Ctrl+Alt+Shift+X`），
  插件按文件名在后端项目里找到这些文件直接导出。快捷键可在 Settings › Keymap 里改。
- `⌘⇧A` 搜 “PatchExport”，或 **Tools** 菜单 → 「PatchExport: 导出增量补丁…」
- **Git 分支右键**
  - 「导出此分支最新一次提交的文件」：导出该分支最新那个提交改动的文件
  - 「导出 HEAD 相对此分支的改动」：导出当前分支从与该分支分叉以来的所有改动
- **项目树右键 › PatchExport › 导出选中文件为增量补丁**：选中的文件或目录
  （目录会展开成其中所有文件）直接导出，不经过 git

注：OpenIDEA 插件 API（核对到 v0.1.60 和 2026-12-15 nightly，API 1.23）
没有「Git 提交记录右键」和「Git Log 改动文件列表右键」扩展点（已提
[l0ng-ai/openidea#10646](https://github.com/l0ng-ai/openidea/issues/10646)），所以用剪贴板衔接。
同样没有提交记录右键扩展点，只有分支右键 `git.branch.context` 和分支
弹窗 `git.branches.popup`。要导出任意一个提交，用命令里的「从提交记录里选
一条」，或在分支上右键导出它的最新提交。

## 交互流程

1. 选基准：未提交改动 / 最近一次提交 / 从最近 30 条提交记录里选一条 /
   手动输入 commit 或分支名（分支名按「HEAD 相对该分支」处理，短名如 `dev`
   也可以）。从分支右键或项目树进来时跳过这一步。
2. 勾选要导出的改动文件（多选；已删除的文件不会列出）
3. 选目录结构：`classes/com/…` / `WEB-INF/classes/com/…` / 纯包路径
4. 选是否压缩成 zip（macOS 自动排除 `.DS_Store` / `__MACOSX` / `._*`）
5. 选是否同时导出 `.java` 源码（放在补丁的 `src/` 下）
6. 选输出目录 → Maven 编译 → 收集 → 通知结果（按钮可在 Finder / 资源管理器中定位）

勾选文件时默认「全部导出」，也可以「挑选文件…」。第 3–6 步只在第一次需要一步步选，
之后会先问「按上次设置导出」，回车即可。

## 收集规则

| 改动的文件 | 进补丁的位置 |
|---|---|
| `src/main/java/**/X.java` | 本模块 `target/classes` 里的 `X.class` 和 `X$*.class`（内部类、匿名类），放在所选结构前缀下 |
| `src/main/resources/**` | 优先取 `target/classes` 里 Maven 处理过（占位符已替换）的版本，放在所选结构前缀下 |
| `src/main/webapp/**`、`WebRoot/**`、`WebContent/**` | 相对 web 根目录放在补丁根下，例如 `WEB-INF/web.xml`、`index.jsp` |
| 其它（`pom.xml`、测试代码、前端文件等） | 跳过 |

后端仓库自动定位：在打开的文件夹下找含 `pom.xml` 且有 `src/main/java` 的
目录，前后端父文件夹打开方式可用；git 仓库根在上层也可以。项目里有
`mvnw` 就用 Maven Wrapper，否则用 PATH 里的 `mvn`。编译超过 60 秒也不会被
中断，进度条上可以取消。

## 构建、打包与安装（在你的 Mac 上）

前置：Rust（rustup）。`build` 会自动装 `wasm32-wasip2` 目标。

```bash
cargo install --locked --git https://github.com/l0ng-ai/openidea --tag v0.1.60 ide-host --bin openidea-plugin
cd openidea-patch-export
openidea-plugin build        # 产出 dist/plugin.wasm 并做一次 check
```

**自己开发调试**：`openidea-plugin link`，插件直接从这个目录读取，改完重新
`build` 即可。

**装到别的机器 / 发给同事**：

```bash
openidea-plugin pack         # 产出 lin.patch-export-0.5.0.oiplugin（未签名）
```

OpenIDEA → **Settings › Plugins** → 齿轮菜单 → **Install Plugin from Package
File…** 选这个 `.oiplugin`。未签名的包会提示警告，确认即可。需要签名时：

```bash
openidea-plugin keygen lin.key   # 只做一次，妥善保管
openidea-plugin pack --key lin.key --publisher lin
```

（发布者 `lin` 只能签 `lin.*` 开头的插件 id，本插件 id 是 `lin.patch-export`。）

安装后在 Settings › Plugins → PatchExport → Review Permissions → Allow：
`project.read`、`vcs.read`、`storage`（记住选项）、`clipboard.read`（读取 ⌘C 复制的文件名）和 `process:sh`。
`process:sh` 是高风险权限，因为要跑 git / mvn / zip。

版本要求：OpenIDEA 插件 API 1.22 及以上（OpenIDEA v0.1.60 是 1.23）。

## 已知限制

- 删除的类不会处理服务器上的旧 class，需手动删。
- 只支持 Maven，不支持 Gradle；测试代码不导出。
- 导出某个历史提交时，收集的是当前工作区编译出来的 class，不是当时的版本。

## 平台支持

- **macOS**：开箱即用，压缩排除 `.DS_Store` / `__MACOSX`，通知按钮在 Finder 中定位 zip。
- **Windows**：需要 Git for Windows（提供 `sh`，并确保在 PATH 中；或在
  Settings › Plugins 里为 `process:sh` 指定 Git Bash 的 sh.exe 路径）。
  压缩自动改用 PowerShell `Compress-Archive`，通知按钮在资源管理器中定位 zip。
- **Linux**：通知按钮用 xdg-open 打开所在目录。
