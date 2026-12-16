# PatchExport — OpenIDEA 增量补丁导出插件（Maven）

类似 IDEA 的 MyPatcher：选来源、勾选改动文件、选包路径结构，把改动的 `.class`
（含内部类）、资源文件和 webapp 文件打包成增量补丁 zip。

0.8.0 起不依赖 `sh`：只调用 `git` 列改动，class 和资源用 OpenIDEA 的接口读取，zip 由插件
自己生成，保存时弹出「另存为」。和 MyPatcher 一样，**导出前请先在 IDE 里编译**，插件读取的是
`target/classes` 里已经编译好的 class。

## 入口

所有入口都会在屏幕中间弹出 **PatchExport 对话框**，在一页里选完再点「导出」。从项目树多选的文件默认全部勾选，可以筛选、全选或全不选。

- **Git Log 里复制提交号（可多个）**：选中一个或多个提交，复制修订号，按 **`⌘⌥⇧X`**
  （Windows/Linux：`Ctrl+Alt+Shift+X`），对话框里列出这些提交改动文件的合集。
  也可以直接把提交号粘进对话框的「提交号」输入框（空格、逗号或换行分隔）。
- **Git Log 改动文件列表**：多选文件按 `⌘C`，再按 `⌘⌥⇧X`，按文件名在后端项目里匹配。
- `⌘⇧A` 搜 “PatchExport”，或 **Tools** 菜单：默认显示未提交的改动（没有就显示最近一次提交），
  「来源」下拉里可以换成最近 30 条提交里的任意一条。
- **Git 分支右键**：该分支最新一次提交的文件，或 HEAD 相对该分支的改动。
- **项目树右键 › PatchExport**：选中的文件或目录（目录展开成所有文件），不经过 git。

注：OpenIDEA 插件 API（截至 1.23）没有「Git 提交记录右键」和「Git Log 改动文件列表右键」
扩展点（已提 [l0ng-ai/openidea#10646](https://github.com/l0ng-ai/openidea/issues/10646)），所以用剪贴板衔接。

## 对话框（一页选完，全部有默认值）

| 项 | 默认 |
|---|---|
| 来源 / 提交号 | 由入口决定 |
| 文件 | 全部勾选（可筛选、全选 / 全不选） |
| 目录结构 | 上次的选择，第一次是 classes |
| 附带 .java 源码 | 上次的选择，第一次不带 |

点「导出…」后弹出保存窗口，默认文件名就是下面的包名，保存位置自己选。

## 导出结果

不带 git 名称或时间戳，包名就是结构的顶层目录名，解压后先是这一层：

| 目录结构 | zip | 包里 |
|---|---|---|
| classes | `classes.zip` | `classes/com/…` |
| WEB-INF | `WEB-INF.zip` | `WEB-INF/classes/com/…` |
| 纯包路径 | `patch.zip` | `com/…` |

- 如果还带了 webapp 文件或 `.java` 源码，它们放不进 classes 里，这时整个补丁打成 `patch.zip`，
  里面是 `classes/…`、`src/…` 和 web 文件。
- 包里不会有 `.DS_Store`、`__MACOSX`、`._*` 之类的系统文件。
- 有 `.java` 找不到对应 class 时，对话框和完成通知里会列出来，提醒先编译。

## 收集规则

| 改动的文件 | 进补丁的位置 |
|---|---|
| `src/main/java/**/X.java` | 本模块 `target/classes` 里的 `X.class`，以及它在 class 文件里登记的内部类、匿名类（`X$Inner.class`、`X$1.class`，逐层查找），放在所选结构前缀下 |
| `src/main/java/**` 下的非 Java 文件（如 MyBatis Mapper XML） | 取 `target/classes` 里编译时复制过去的版本，放在所选结构前缀下 |
| `src/main/resources/**` | 优先取 `target/classes` 里 Maven 处理过（占位符已替换）的版本，放在所选结构前缀下 |
| `src/main/webapp/**`、`WebRoot/**`、`WebContent/**` | 相对 web 根目录放在补丁根下，例如 `WEB-INF/web.xml`、`index.jsp` |
| 其它（`pom.xml`、测试代码、前端文件等） | 跳过 |

后端仓库自动定位：在打开的文件夹下找含 `pom.xml` 且有 `src/main/java` 的
目录，前后端父文件夹打开方式可用；git 仓库根在上层也可以。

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
openidea-plugin pack         # 产出 lin.patch-export-<版本>.oiplugin（未签名）
```

OpenIDEA → **Settings › Plugins** → 齿轮菜单 → **Install Plugin from Package
File…** 选这个 `.oiplugin`。未签名的包会提示警告，确认即可。需要签名时：

```bash
openidea-plugin keygen lin.key   # 只做一次，妥善保管
openidea-plugin pack --key lin.key --publisher lin
```

（发布者 `lin` 只能签 `lin.*` 开头的插件 id，本插件 id 是 `lin.patch-export`。）

安装后在 Settings › Plugins → PatchExport → Review Permissions → Allow。

## 权限说明 / Permissions

| 权限 | 为什么需要 |
|---|---|
| `process:git`（高风险） | 只运行 `git` 的只读命令列改动文件和提交：`git diff --name-only`、`git diff-tree`、`git log`、`git ls-files`、`git rev-parse`、`git show-ref`。不改动仓库，不联网。 |
| `clipboard.read` | 读取你在 Git Log 里复制的提交号或文件名，只在按 ⌘⌥⇧X 或点「读剪贴板」时读取。 |
| `vcs.read` | 在 Git 分支右键菜单里拿到所选分支。 |
| `project.read` | 找到 Maven 后端仓库，读取改动的源码、资源和 `target/classes` 里的 class。 |
| `storage` | 记住上次的目录结构和是否带源码。 |

English: PatchExport exports incremental deployment patches for Maven projects
(changed `.class` files including inner classes, resources and webapp files)
from uncommitted changes, one or more commits, a branch, or files selected in the
Project view. `process:git` runs read-only git commands (`diff --name-only`,
`diff-tree`, `log`, `ls-files`, `rev-parse`, `show-ref`) to list changed files; it
never modifies the repository or uses the network. Class files and resources are read
with `project.read`, the zip is built in the plugin, and the user saves it through the
dialog's save-as prompt, so the plugin needs no file-system write permission.
`clipboard.read` reads copied commit hashes or file names, only when the user presses
the shortcut or the dialog's "read clipboard" button.

版本要求：OpenIDEA 插件 API 1.22 及以上（OpenIDEA v0.1.60 是 1.23）。

## 已知限制

- 删除的类不会处理服务器上的旧 class，需手动删。
- 只支持 Maven，不支持 Gradle；测试代码不导出。
- 导出某个历史提交时，收集的是当前工作区编译出来的 class，不是当时的版本。

## 平台支持

- **macOS / Linux**：装了 git 即可。
- **Windows**：装了 Git for Windows 即可（`git.exe` 默认就在 PATH 里），不再需要 `sh`。
  如果授权 `process:git` 时还没装 Git，会提示找不到 git：装好后在 Settings › Plugins › PatchExport
  里取消再重新勾选 `process:git`，或者直接选择 `C:\Program Files\Git\cmd\git.exe`。
