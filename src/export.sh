#!/bin/sh
# PatchExport 内置脚本（Maven 项目）
# 用法：
#   export.sh commits               列最近 30 条提交（hash<TAB>说明）
#   export.sh list <基准>           列改动文件（每行一个，相对后端仓库根；不含已删除的文件）
#   export.sh expand                从 stdin 读绝对路径（项目树里选中的文件/目录），
#                                   第一行输出 REPO=<后端仓库绝对路径>，之后每行一个相对文件
#   export.sh export <结构> <zip:yes/no> <输出目录> <源码:yes/no>
#                                   从 stdin 读要导出的文件清单，编译并收集
#   export.sh match                 从 stdin 读文件名或路径，第一行 REPO=…，之后是匹配到的文件，
#                                   找不到的输出 MISSING=<名字>
#   export.sh reveal <路径>         在系统文件管理器中定位
# 基准：
#   WORKTREE         未提交的改动（含未跟踪文件）
#   COMMIT:<rev>     这一个提交的改动（相对它的第一个父提交；根提交也可以）
#   COMMITS:<a b c>  多个提交的改动合在一起（空格或逗号分隔）
#   RANGE:<ref>      当前 HEAD 相对 <ref> 的改动（从两者分叉点算起）
#   AUTO:<文本>      手动输入：是分支名就按 RANGE，否则按 COMMIT
# 环境变量 PATCH_REPO：指定后端仓库目录（不设则自动查找）
set -eu
MODE="${1:-}"

if [ "$MODE" = "reveal" ]; then
  TARGET="${2:-}"
  case "$(uname -s)" in
    Darwin) open -R "$TARGET" ;;
    MINGW*|MSYS*|CYGWIN*)
      WIN_PATH=$(cygpath -w "$TARGET" 2>/dev/null || echo "$TARGET")
      explorer.exe "/select,$WIN_PATH" || true ;;
    *) xdg-open "$(dirname "$TARGET")" ;;
  esac
  exit 0
fi

TMP=$(mktemp -d 2>/dev/null || mktemp -d -t patchexport)
trap 'rm -rf "$TMP"' EXIT

# 后端仓库（Maven）：从某个路径往上找，到项目根为止，取最外层含 pom.xml 的目录
outer_pom_dir() {
  d="$1"; [ -d "$d" ] || d=$(dirname "$d")
  found=""
  while :; do
    [ -f "$d/pom.xml" ] && found="$d"
    [ "$d" = "$PROJECT_ROOT" ] && break
    parent=$(dirname "$d")
    [ "$parent" = "$d" ] && break
    d="$parent"
  done
  printf '%s' "$found"
}

PROJECT_ROOT=$(pwd -P)

locate_repo() {
  if [ -n "${PATCH_REPO:-}" ]; then
    printf '%s' "$PATCH_REPO"; return
  fi
  if [ -f pom.xml ]; then printf '%s' "$PROJECT_ROOT"; return; fi
  # 当前目录下 3 层内含 pom.xml 且有 src/main/java 的目录，取路径最短的
  find . -maxdepth 3 -name pom.xml -not -path '*/node_modules/*' 2>/dev/null \
    | sed 's|/[^/]*$||' | awk '{ print length($0) "\t" $0 }' | sort -n | cut -f2- > "$TMP/poms"
  while IFS= read -r d || [ -n "$d" ]; do
    if find "$d" -maxdepth 4 -type d -path '*/src/main/java' 2>/dev/null | grep -q .; then
      (cd "$d" && pwd -P); return
    fi
  done < "$TMP/poms"
}

enter_repo() {
  REPO=$(locate_repo)
  [ -n "$REPO" ] || { echo "没找到 Maven 后端仓库（pom.xml），请确认打开的是前后端父文件夹或后端目录" >&2; exit 1; }
  cd "$REPO"
  git rev-parse --is-inside-work-tree >/dev/null 2>&1 || { echo "$REPO 不在 git 仓库里" >&2; exit 1; }
}

GIT="git -c core.quotepath=off"

# 把基准解析成 WORKTREE / COMMIT:<sha> / RANGE:<ref>
resolve_base() {
  b="$1"
  case "$b" in
    WORKTREE|COMMIT:*|COMMITS:*|RANGE:*) printf '%s' "$b"; return ;;
    AUTO:*) t="${b#AUTO:}" ;;
    *) t="$b" ;;
  esac
  t=$(printf '%s' "$t" | sed 's/^[[:space:]]*//;s/[[:space:]]*$//')
  [ -n "$t" ] || { echo "基准为空" >&2; exit 1; }
  for ref in "refs/heads/$t" "refs/remotes/$t" "$t"; do
    case "$ref" in refs/*) ;; *) continue ;; esac
    if git show-ref --verify -q "$ref"; then
      case "$ref" in refs/tags/*) ;; *) printf 'RANGE:%s' "$ref"; return ;; esac
    fi
  done
  if git rev-parse --verify -q "$t^{commit}" >/dev/null; then
    printf 'COMMIT:%s' "$t"; return
  fi
  echo "找不到提交或分支：$t" >&2; exit 1
}

changed_files() {
  base=$(resolve_base "$1")
  case "$base" in
    WORKTREE)
      { $GIT diff --name-only --relative --diff-filter=d HEAD
        $GIT ls-files --others --exclude-standard; } | sort -u
      ;;
    COMMIT:*)
      c="${base#COMMIT:}"
      if git rev-parse --verify -q "$c^1" >/dev/null; then
        $GIT diff --name-only --relative --diff-filter=d "$c^1" "$c"
      else
        # 根提交没有父提交
        $GIT diff-tree -r --root --no-commit-id --name-only --relative --diff-filter=d "$c"
      fi
      ;;
    COMMITS:*)
      # 多个提交（空格或逗号分隔）：各自的改动合在一起；不在本仓库的提交号输出 MISSING=
      for c in $(printf '%s' "${base#COMMITS:}" | tr ',' ' '); do
        if git rev-parse --verify -q "$c^{commit}" >/dev/null; then
          changed_files "COMMIT:$c"
        else
          echo "MISSING=$c"
        fi
      done | sort -u
      ;;
    RANGE:*)
      r="${base#RANGE:}"
      $GIT diff --name-only --relative --diff-filter=d "$r...HEAD"
      ;;
  esac
}

case "$MODE" in
  commits)
    enter_repo
    git log -30 --pretty=format:'%H%x09%h %ad %an  %s' --date=format:'%m-%d %H:%M'
    echo
    ;;
  list)
    enter_repo
    echo "REPO=$REPO"
    changed_files "${2:-WORKTREE}" > "$TMP/list"
    cat "$TMP/list"
    if ! grep -q . "$TMP/list"; then
      # 后端目录下没有改动时，数一下整个 git 仓库里的改动，方便提示用户
      ( cd "$(git rev-parse --show-toplevel)" && changed_files "${2:-WORKTREE}" ) > "$TMP/all" 2>/dev/null || :
      echo "OUTSIDE=$(grep -c . "$TMP/all" || true)"
    fi
    ;;
  match)
    # 从 stdin 读文件名或路径（Git Log 改动列表里 ⌘C 复制出来的是文件名），
    # 在后端仓库的 git 文件里找对应的文件
    enter_repo
    echo "REPO=$REPO"
    cat > "$TMP/names"
    { $GIT ls-files; $GIT ls-files --others --exclude-standard; } | sort -u > "$TMP/tracked"
    while IFS= read -r n || [ -n "$n" ]; do
      n=$(printf '%s' "$n" | sed 's/^[[:space:]]*//;s/[[:space:]]*$//')
      [ -n "$n" ] || continue
      case "$n" in
        */*)  # 路径：按结尾匹配
          awk -v n="$n" '{ l=length(n); if ($0 == n || (length($0) > l && substr($0, length($0)-l) == "/" n)) print }' "$TMP/tracked" > "$TMP/hit" ;;
        *)    # 文件名
          awk -v n="$n" '{ k=split($0, a, "/"); if (a[k] == n) print }' "$TMP/tracked" > "$TMP/hit" ;;
      esac
      if grep -q . "$TMP/hit"; then cat "$TMP/hit"; else echo "MISSING=$n"; fi
    done < "$TMP/names" | awk '!seen[$0]++'
    ;;
  expand)
    cat > "$TMP/sel"
    REPO=""
    while IFS= read -r p || [ -n "$p" ]; do
      [ -n "$p" ] || continue
      r=$(outer_pom_dir "$p")
      if [ -z "$r" ]; then echo "所选文件不在 Maven 项目里：$p" >&2; exit 1; fi
      r=$(cd "$r" && pwd -P)
      if [ -z "$REPO" ]; then REPO="$r"
      elif [ "$REPO" != "$r" ]; then echo "所选文件分属不同的 Maven 项目，请分开导出" >&2; exit 1
      fi
    done < "$TMP/sel"
    [ -n "$REPO" ] || { echo "没有选中文件" >&2; exit 1; }
    echo "REPO=$REPO"
    while IFS= read -r p || [ -n "$p" ]; do
      [ -n "$p" ] || continue
      if [ -d "$p" ]; then
        find "$p" -type f -not -path '*/target/*' -not -path '*/.git/*' -not -name '.DS_Store'
      else
        printf '%s\n' "$p"
      fi
    done < "$TMP/sel" | while IFS= read -r f || [ -n "$f" ]; do
      abs=$(cd "$(dirname "$f")" && pwd -P)/$(basename "$f")
      printf '%s\n' "${abs#"$REPO"/}"
    done | sort -u
    ;;
  export)
    enter_repo
    STRUCTURE="${2:-classes}"     # classes | webinf | package
    DO_ZIP="${3:-yes}"
    OUTDIR="${4:-.}"
    WITH_SOURCE="${5:-no}"
    cat > "$TMP/files"
    grep -q . "$TMP/files" || { echo "没有勾选任何文件" >&2; exit 1; }

    case "$STRUCTURE" in
      classes) PREFIX="classes" ;;
      webinf)  PREFIX="WEB-INF/classes" ;;
      package) PREFIX="" ;;
      *) echo "未知结构 $STRUCTURE" >&2; exit 1 ;;
    esac

    # 有 Java 或资源改动才需要编译；优先用项目自带的 Maven Wrapper
    if grep -qE '(^|/)src/main/(java/.*\.java|resources/)' "$TMP/files"; then
      if [ -f ./mvnw ]; then MVN="sh ./mvnw"
      elif command -v mvn >/dev/null 2>&1; then MVN=mvn
      elif command -v mvn.cmd >/dev/null 2>&1; then MVN=mvn.cmd
      else echo "找不到 Maven：项目里没有 mvnw，PATH 里也没有 mvn" >&2; exit 1
      fi
      echo "Maven 编译中…"
      $MVN -q compile -DskipTests >"$TMP/mvn.log" 2>&1 || {
        tail -n 40 "$TMP/mvn.log" >&2
        echo "Maven 编译失败（上面是最后 40 行输出）" >&2; exit 1; }
    fi

    # 先在临时目录里按补丁结构摆好，最后再决定打包哪一层
    OUT="$TMP/stage"
    mkdir -p "$OUT" "$OUTDIR"
    OUTDIR=$(cd "$OUTDIR" && pwd -P)
    : > "$TMP/count"

    put() { # put <源文件> <补丁内路径> <说明>
      mkdir -p "$(dirname "$OUT/$2")"
      cp "$1" "$OUT/$2"
      echo "+ $2${3:+ ($3)}"
      echo x >> "$TMP/count"
    }

    while IFS= read -r f || [ -n "$f" ]; do
      [ -n "$f" ] || continue
      case "$f" in
        src/main/java/*.java|*/src/main/java/*.java)
          [ -f "$f" ] || { echo "- 跳过 $f（文件不存在）"; continue; }
          module="${f%%src/main/java/*}"            # 例如 "user-service/" 或 ""
          rel="${f#*src/main/java/}"                 # com/acme/User.java
          dir=$(dirname "$rel"); [ "$dir" = "." ] && dir=""
          cls=$(basename "$rel" .java)
          classes="${module}target/classes${dir:+/$dir}"
          n=0
          if [ -d "$classes" ]; then
            find "$classes" -maxdepth 1 -type f \( -name "$cls.class" -o -name "$cls\$*.class" \) > "$TMP/cls"
            while IFS= read -r cf || [ -n "$cf" ]; do
              put "$cf" "${PREFIX:+$PREFIX/}${dir:+$dir/}$(basename "$cf")"
              n=$((n+1))
            done < "$TMP/cls"
          fi
          [ "$n" -gt 0 ] || echo "! 没找到 $f 的 class（在 $classes 下）"
          if [ "$WITH_SOURCE" = "yes" ]; then put "$f" "src/$rel" "源码"; fi
          ;;
        src/main/resources/*|*/src/main/resources/*)
          [ -f "$f" ] || { echo "- 跳过 $f（文件不存在）"; continue; }
          module="${f%%src/main/resources/*}"
          rel="${f#*src/main/resources/}"
          # 优先用 Maven 处理过（占位符替换后）的版本
          src="$f"; [ -f "${module}target/classes/$rel" ] && src="${module}target/classes/$rel"
          put "$src" "${PREFIX:+$PREFIX/}$rel" "资源"
          ;;
        src/main/webapp/*|*/src/main/webapp/*|WebRoot/*|*/WebRoot/*|WebContent/*|*/WebContent/*)
          [ -f "$f" ] || { echo "- 跳过 $f（文件不存在）"; continue; }
          case "$f" in
            *src/main/webapp/*) rel="${f#*src/main/webapp/}" ;;
            *WebRoot/*)         rel="${f#*WebRoot/}" ;;
            *)                  rel="${f#*WebContent/}" ;;
          esac
          put "$f" "$rel" "Web 资源"
          ;;
        *)
          echo "- 跳过 $f"
          ;;
      esac
    done < "$TMP/files"

    count=$(wc -l < "$TMP/count" | tr -d ' ')
    [ "$count" -gt 0 ] || { rm -rf "$OUT"; echo "没收集到任何文件：检查改动是否已保存、编译产物是否在 target/classes" >&2; exit 1; }

    # 清掉 macOS 系统文件，避免进补丁包
    find "$OUT" \( -name '.DS_Store' -o -name '._*' \) -exec rm -f {} +

    # 打包哪一层：文件都在结构的顶层目录里（classes / WEB-INF）时，
    # 包名就叫这个目录名，包里直接是它的内容（例如 classes.zip 里直接是 com/…）；
    # 纯包路径结构，或者还带了 Web 资源/源码，就把整个补丁根打成 patch.zip
    TOP="${PREFIX%%/*}"
    NAME=patch; ROOT="$OUT"
    if [ -n "$TOP" ] && [ "$(ls -A "$OUT")" = "$TOP" ]; then
      NAME="$TOP"; ROOT="$OUT/$TOP"
    fi

    if [ "$DO_ZIP" = "yes" ]; then
      DEST="$OUTDIR/$NAME.zip"
      OVER=""; [ -e "$DEST" ] && OVER="，已覆盖同名旧包"
      rm -f "$DEST"   # 同名包直接覆盖
      if command -v zip >/dev/null 2>&1; then
        # COPYFILE_DISABLE 防止 zip 写入 __MACOSX 资源叉；-x 再兜底排除
        ( cd "$ROOT" && COPYFILE_DISABLE=1 zip -qr "$DEST" . -x '*.DS_Store' '__MACOSX/*' '*/._*' )
      else
        # Windows（Git Bash 通常没有 zip）：用 PowerShell Compress-Archive，打包目录里的内容
        WIN_ROOT=$(cygpath -w "$ROOT" 2>/dev/null || echo "$ROOT")
        WIN_DEST=$(cygpath -w "$DEST" 2>/dev/null || echo "$DEST")
        powershell.exe -NoProfile -Command "Compress-Archive -Force -Path '$WIN_ROOT\\*' -DestinationPath '$WIN_DEST'" >/dev/null
      fi
      echo "完成：$DEST（$count 个文件$OVER）"
      echo "RESULT_PATH=$DEST"
    else
      # 不压缩时输出同名目录；已有同名目录就加序号，不动你原来的文件
      DEST="$OUTDIR/$NAME"; i=2
      while [ -e "$DEST" ]; do DEST="$OUTDIR/$NAME-$i"; i=$((i+1)); done
      mkdir -p "$DEST"
      cp -R "$ROOT"/. "$DEST"/
      echo "完成：$DEST（$count 个文件，未压缩）"
      echo "RESULT_PATH=$DEST"
    fi
    ;;
  *)
    echo "未知模式 $MODE" >&2; exit 1 ;;
esac
