# 设计方案：Quiet 原生 EPUB 阅读器与双向读书笔记

> **状态**：方案定稿（待用户确认后进入阶段 0 实施）  
> **目标仓库**：`jiayuhou34-sys/quiet-md`（Fork 自 `s1dashu/quiet-md`，特性分支 `feat/epub-reader`）  
> **技术栈**：Rust (Edition 2024) + GPUI（与 Quiet 100% 同栈，无 WebView / 无 Electron / 无 C 光栅引擎）  
> **适用端**：桌面端（macOS / Windows / Linux）首发，核心层与 UI 布局同步为 iOS / Android 预留完整接口

---

## 1. 需求定稿与核心决策

以下为核心功能与已确认的设计决策：

| 维度 | 确认方案 |
|---|---|
| **阅读器格式** | 原生集成开源 Rust EPUB 引擎（`rbook`，Apache-2.0），支持 EPUB 2 & EPUB 3 |
| **渲染与性能** | 纯 Rust 解析 + 复用 Quiet 同一套 **GPUI 虚拟列表 + 原生文字排版引擎**，按章懒加载与相邻章预取，对齐 120Hz 流畅度 |
| **翻页模式** | **上下连续滚动 / 左右分页翻页 可实时切换**，切换时通过语义锚点保持当前阅读位置不跳偏 |
| **摘录与批注** | 划词高亮、写批注、改色、删除；**绝不修改原始 `.epub` 文件**，批注独立存于 Sidecar 元数据 |
| **读书笔记格式与位置** | 标准 **Markdown（`.md`）**；统一放在库内 **`读书笔记/`** 大文件夹下，**自动按书名创建子文件夹**（`读书笔记/<书名>/<书名> · 读书笔记.md`） |
| **同步方式** | **双向同步**：阅读器内增删改批注 ↔ 在 `.md` 读书笔记内编辑批注互相实时/自动同步，绝不破坏用户手写的其他感悟与排版 |
| **阅读器内提醒与小窗** | 正文高亮 + 批注角标提醒 + 目录计数 + 滚动/进度条刻度；点击后在文字旁弹出**锚定轻量浮窗（Popover）**，支持原地查看/编辑/跳笔记 |
| **上游适配** | 95%+ 代码隔离在独立 crate `crates/reader` 与 `src/reader/`，侵入 `quiet-md` 上游代码控制在 < 150 行 |
| **移动端预留** | 无头核心引擎 `ReaderEngine`（VFS 抽象 + 命令/事件协议）+ 跨屏稳定语义锚点 + `theme::compact` 底部抽屉与触控接口预留 |

---

## 2. 技术选型与渲染架构

### 2.1 为什么选 `rbook` + Quiet 原生 GPUI 块级渲染

| 对比方案 | 优点 | 缺陷 / 放弃原因 |
|---|---|---|
| **WebView / foliate-js** | CSS 还原度最高 | 违背同一技术栈要求；引入 WebView 违背 Quiet 无壳高性能理念；内存暴涨；与编辑器两套字体/主题/选区割裂 |
| **GPUI + MuPDF（如 `kitab`）** | 格式广、固定版式准 | MuPDF 为 **AGPL-3.0** 协议（与 MIT 冲突）；整页位图光栅化无法与 Quiet 原生文本渲染统一；移动端交叉编译重；内联小窗交互生硬 |
| **`rbook` + `html5ever` + GPUI 原生块渲染（选定）** | 纯 Rust、Apache-2.0；零 WebView；100% 复用 Quiet 字体/主题/排版/手势；百万字级虚拟列表性能；桌面/iOS/Android/WASM 全端同源 | 极少数重度复杂 CSS / 固定版式（Fixed-Layout）EPUB 还原度低于浏览器（已在边界内接受，优先保障流式书籍阅读与深度笔记体验） |

> 关键加分项：`quiet-md` 的 `crates/core/Cargo.toml` 已经引入了 `html5ever`、`markup5ever_rcdom`、`quick-xml`、`image`、`resvg`、`katex-rs`、`unicode-segmentation`，新增依赖极少（核心仅新增 `rbook` + 轻量 CSS 选择器/属性解析器）。

### 2.2 分层架构图

```mermaid
flowchart TB
    subgraph Host["Quiet 宿主层（极薄胶水 < 150 行）"]
        H1["store.rs: DocKind::Book"]
        H2["shown.rs: .epub 识别"]
        H3["app.rs: 视图路由 & 深链跳转"]
        H4["sidebar / folder_page / search / trash"]
    end

    subgraph UI["src/reader/ (GPUI 视图与交互层)"]
        U1["ReaderView (主容器 + 工具栏)"]
        U2["ScrollViewport (连续滚动虚拟列表)"]
        U3["PagedViewport (左右分页视图 + 双栏支持)"]
        U4["SelectionBar (划词高亮浮条)"]
        U5["AnnotationPopover (锚定轻量浮窗)"]
        U6["TocDrawer & ProgressTicks (目录与刻度)"]
        U7["CompactAdapter (theme::compact 移动端槽位)"]
    end

    subgraph Core["crates/reader (纯 Rust 无 GPUI 核心层)"]
        C1["ReaderEngine (Headless 状态机 / Command & Event)"]
        C2["epub: rbook 解析 + 章节懒加载缓存"]
        C3["xhtml: html5ever -> BookChapter/BookBlock"]
        C4["anchor: 跨屏稳定语义锚点 + 可选 EPUB CFI"]
        C5["store: .quiet/reader/ Sidecar 持久化"]
        C6["note_sync: 读书笔记/<书名>/*.md 双向同步引擎"]
    end

    subgraph Platform["平台抽象层"]
        P1["BookFs trait -> fdl_core::vfs"]
        P2["桌面对接 / iOS & Android GPUI / 预留 UniFFI"]
    end

    Host --> UI
    Host --> C1
    UI <--> C1
    C1 --> C2 & C3 & C4 & C5 & C6
    C2 & C5 & C6 --> P1
    C1 -.-> P2
```

---

## 3. 核心模块详细设计

### 3.1 EPUB 解析与章节块模型（`crates/reader/src/epub` & `xhtml`）

1. **懒加载策略（高性能核心）**：
   - 打开 `.epub` 时，仅解析 `container.xml`、`OPF` 元数据（书名、作者、语言、封面路径、Spine 列表）和 `TOC`（EPUB 3 `nav.xhtml` 优先，回退 EPUB 2 `toc.ncx`），耗时目标 **< 30ms**。
   - 仅解析当前所在 Spine 章节的 XHTML，后台线程预取 `spine - 1` 与 `spine + 1`，LRU 缓存保留最近 5 章的 `BookChapter`。
   - 书内图片按需从 ZIP 解压到缓存（内存 LRU + 磁盘缩略缓存），支持 GPUI 异步解码，避免整本书加载爆内存。
2. **章节内容结构（`BookChapter` → `Vec<BookBlock>`）**：
   - 支持块类型：`Heading(1..6)`、`Paragraph`、`Blockquote`、`ListItem`、`CodeBlock`、`Table`、`Image { href, alt, caption }`、`Divider`、`FootnoteDef`。
   - 支持行内样式：粗体、斜体、下划线、删除线、行内代码、上下标、书内超链接/脚注引用、基础 CSS 对齐与缩进（`text-align`、`text-indent`、`font-weight`、`font-style`、`margin` 级别）。
   - 为每个块分配稳定的章节内序号 `block_index` 及节点路径 `dom_path`，供锚点系统使用。

### 3.2 跨屏稳定语义锚点（`crates/reader/src/anchor`）

批注与阅读进度**严禁保存像素偏移或屏幕行号**，统一使用屏幕无关的 `TextAnchor`：

```rust
pub struct TextAnchor {
    /// EPUB Spine 中的章节相对路径（如 "OEBPS/Text/ch03.xhtml"），比纯下标更稳
    pub spine_href: String,
    /// 章节内块序号（快速定位）
    pub block_index: usize,
    /// 块内 UTF-8 字节区间（支持跨块选区，采用起止位置对）
    pub start_block: usize,
    pub start_utf8: usize,
    pub end_block: usize,
    pub end_utf8: usize,
    /// 上下文指纹（前后各 24 个字符），用于容错校验与未来重解析自愈
    pub prefix_ctx: String,
    pub exact_quote: String,
    pub suffix_ctx: String,
    /// 可选标准 EPUB CFI，便于跨工具互操作
    pub cfi: Option<String>,
}
```

### 3.3 可切换翻页模式（上下连续滚动 ⇄ 左右分页翻页）

两种模式共享同一套 `BookChapter` 块模型与 GPUI 文本排版（`TextLayout`），通过统一 `ViewportController` 切换：

1. **上下连续滚动模式（`ScrollViewport`）**：
   - 使用 GPUI 虚拟列表渲染当前章节的所有 `BookBlock`，只绘制可见视口 + 上下缓冲区。
   - 滚到章末/章首支持平滑衔接上一章/下一章（或底部「下一章」提示条 + 快捷键翻章）。
2. **左右分页翻页模式（`PagedViewport`）**：
   - 利用 GPUI 文本排版测算结果，对当前章节按当前视口高度 `viewport_height`（以及宽屏可选单栏/双栏）进行**按行切页（`PageSlice { start_block, start_line, end_block, end_line }`）**，绝不把一行字截成两半，图片整块防裁切。
   - 支持键盘 `←`/`→`、`Space`、点击左右热区、触控板横向滑动、移动端左右扫动翻页；底部显示「本章第 X/Y 页 · 全书进度 Z%」。
   - 窗口 resize 或调整字号/行距时，异步重算当前章 `PageSlice` 并自动锚定回当前阅读段首的 `TextAnchor`。
3. **无感切换**：
   - 用户点击工具栏「滚动 / 分页」开关时，读取当前视口顶部可见第一个字的 `TextAnchor`，切换到另一模式后立刻滚动/翻页到同一锚点。

### 3.4 批注存储（Sidecar，零污染原书）

- **书本唯一标识 `book_id`**：基于首次识别生成的 UUID，写入 `.quiet/reader/books.json` 索引（映射 `book_id ↔ 相对路径 + 文件内容前 64KB + 大小指纹`，防止重命名或移动 `.epub` 后丢失批注关联）。
- **Sidecar 存储结构**（置于当前库 `.quiet/reader/<book_id>/` 下，对齐 Quiet FORMAT 6 多端友好设计）：
  ```text
  .quiet/reader/
  ├── books.json                         # book_id <-> epub 路径 / 指纹 / 对应读书笔记路径映射
  └── <book_id>/
      ├── meta.json                      # 书名、作者、封面哈希、最后阅读锚点、翻页模式偏好
      └── annotations/
          └── <device_id>.json           # 本设备的批注列表（按 annotation_id 字段级 LWW 合并）
  ```
- **单条批注模型 `Annotation`**：
  ```rust
  pub struct Annotation {
      pub id: String,                    // 8 位短唯一 ID，如 "a1b2c3d4"
      pub book_id: String,
      pub anchor: TextAnchor,
      pub chapter_title: String,         // 所属 TOC 章节名（供读书笔记分组）
      pub spine_order: usize,            // 章节顺序（供读书笔记排序）
      pub color: HighlightColor,         // Yellow | Green | Blue | Pink | Purple
      pub quote: String,                 // 原文摘录
      pub note: String,                  // 用户批注正文（支持多段 Markdown）
      pub tags: Vec<String>,             // 预留标签字段（二期 UI 放开）
      pub created_at: i64,
      pub updated_at: i64,
      pub note_updated_at: i64,          // 批注正文独立时间戳（供双向同步精准判新）
      pub deleted: bool,                 // 软删除标记（30 天 tombstone，防误删与冲突回弹）
  }
  ```

### 3.5 读书笔记自动生成与「双向同步」引擎（`crates/reader/src/note_sync`）

#### A. 目录与文件命名规范
按照确认方案，在当前 Quiet 库的顶层目录自动维护 `读书笔记/` 大文件夹（可在设置中修改大文件夹名），并按书名自动建立子文件夹：

```text
<Quiet 库根目录>/
├── 书架/
│   └── 置身事内.epub
└── 读书笔记/
    └── 置身事内/
        ├── 置身事内 · 读书笔记.md       # 自动生成并双向同步的主读书笔记
        └── .assets/                     # 预留：该书封面图、摘录插图缓存
```

- 重名书自动按 Quiet 规范加后缀 ` (2)`，并在 Frontmatter 中写入 `book_id` 强绑定；即使之后手动重命名文件夹或笔记文件，通过 `book_id` 映射表仍可追踪。

#### B. 干净、无脏标记且 100% 兼容 Quiet Markdown 往返的文档格式

经过对 `crates/core/src/markdown.rs` 的核查，Quiet 原生支持 YAML Frontmatter、`> [!type]` Callout（无损往返）与自定义协议链接。因此读书笔记**不暴露丑陋的 `<!-- ... -->` 注释**，而是用 Quiet 原生美观的 **Callout 卡片**作为每条摘录/批注的精确边界：

```markdown
---
book_id: "bk_01j9x7k2"
book_title: "置身事内"
book_author: "兰小欢"
book_path: "../../书架/置身事内.epub"
progress: "34%"
updated_at: "2026-12-06T00:10:00+08:00"
---

# 《置身事内》读书笔记

> 这里可以自由写全书总评、阅读背景、思维导图或双链，双向同步永远不会改动此区域。

## 第一章 地方政府的权力与事务

> [!quote] ● [回到原文](quiet://book/bk_01j9x7k2?ann=a1b2c3d4&color=yellow)
> 事权划分的三大理论：公共服务的规模经济、信息复杂性、激励相容。
>
> **批注**：这三条框架几乎可以解释所有大型组织的集权与分权权衡，可以和[[组织设计笔记]]对照看。

（你在 Callout 卡片之外自由补充的章节总结、表格、代码块，同步引擎一律原样保留。）

## 第二章 财税与政府行为

> [!quote] ● [回到原文](quiet://book/bk_01j9x7k2?ann=e5f60718&color=green)
> 分税制改革后，中央拿走了大头税收，地方则依赖土地财政。
```

**为什么这个格式对双向同步极其稳健？**
1. **边界零歧义**：每一个包含 `quiet://book/<book_id>?ann=<id>` 链接的 Callout 块对应一条精确的 `Annotation`。块内 `**批注**：` 之后到 Callout 结束的所有内容就是该条批注正文；Callout 之外的所有内容都是用户的自由写作区，**永远不被覆盖**。（历史笔记标题行里的 `黄色摘录` 等颜色文字仍可解析，颜色以链接参数为准。）
2. **视觉美观**：在 Quiet 编辑器、Obsidian、GitHub 中都能直接渲染成带色条的引用卡片，零噪音符号。
3. **只读保护**：即使用户在 `.md` 里不小心修改了原文摘录，也不会破坏 Sidecar 里的 `TextAnchor` 定位；用户改了 `**批注**：` 后面的文字（或增删整段批注），反向解析精准识别。

#### C. 双向同步状态机与防回环机制

在 `.quiet/reader/<book_id>/sync_state.json` 记录每条批注上次双向对齐时的基线哈希：
`Map<ann_id, { synced_note_hash, synced_color, file_mtime_ms, last_written_file_hash }>`。

1. **正向同步（阅读器 → `.md`）**：
   - 触发时机：阅读器内新增/编辑/改色/删除批注后防抖 300ms。
   - 执行步骤：
     1. 读取现有 `.md`（若不存在则按模板创建 `读书笔记/<书名>/<书名> · 读书笔记.md`）；
     2. 仅更新 Frontmatter 中的 `progress` / `updated_at`；
     3. 对已有 `ann_id` 的 Callout 块原地替换其标题行与批注内容（颜色只保存在链接参数里）；
     4. 对新增 `ann_id`，定位对应 `## <章节名>`（不存在则按 `spine_order` 插入对应章节位置），按 `anchor` 在章内的位置升序插入 Callout；
     5. 对已软删除的 `ann_id`，移除对应 Callout（若该章节下无其他批注且无用户手写内容，可保持标题或按设置清理）；
     6. 计算写入后整文件 SHA-256 存入 `last_written_file_hash`，走 Quiet `Store` 写锁原子落盘。
2. **反向同步（`.md` → 阅读器）**：
   - 触发时机：Quiet 编辑器保存该 `.md` 文件、磁盘监听器（`disk_watch`）检测到外部编辑器改动，或打开对应 `.epub` 时自检。
   - **防回环**：先计算当前 `.md` 文件哈希，若等于 `last_written_file_hash` 直接跳过，杜绝死循环。
   - **差异判定**：
     - 解析文档中全部带 `quiet://book/<book_id>?ann=<id>` 的 Callout，提取 `(id, color, note_text)`；
     - 若某 `id` 的 `hash(note_text) != synced_note_hash`：
       - 若阅读器侧 `hash(sidecar.note) == synced_note_hash`（单边改动）→ 直接将 `.md` 中的 `note_text` 反写回 Sidecar，更新 `synced_note_hash`，向打开的 `ReaderView` 推送 `ReaderEvent::AnnotationUpdated(id)`，小窗即时更新；
       - 若两边同时改过（离线/并发双边改动）→ 按时间戳取较新版本写入，并将另一边内容以「冲突备份」追加保留在批注末尾（`--- [另一端修改] ...`）同时给轻提示，**绝不静默丢字**；
     - 若某已知 `id` 在 `.md` 中被整块删除，且 `sidecar.updated_at <= last_sync_at`：将 Sidecar 中该条目设为 `deleted = true`（保留 30 天软删除记录，支持撤回/恢复），阅读器高亮即时取消。
   - **重要保护**：用户直接在 `.md` 里手写的非 Callout 区域永远只读保留，绝不解析为批注，也不被删除。

### 3.6 阅读器内的提醒与锚定轻量浮窗（`src/reader/popover_view.rs`）

1. **三处可视化提醒**：
   - **正文内**：摘录区域渲染柔和半透明高亮底色（适配浅色/深色主题）；**若该摘录包含批注正文**，在摘录末尾行内或段落右侧边栏绘制醒目的「批注气泡角标」（带对应高亮色圆点；多条合并时显示数字角标），悬停时轻微高亮提示可点击。
   - **目录抽屉**：每章标题右侧显示本章摘录/批注数量徽标。
   - **进度/滚动条轨道**：在对应位置绘制微型高亮色刻度线，鼠标移入可预览章节/批注，点击直达。
2. **锚定轻量浮窗（Popover Card）**：
   - **触发**：点击正文中任意高亮区域或批注气泡角标。
   - **定位**：计算被点击片段的屏幕 `Bounds<Pixels>`，用 GPUI `anchored().attach()` 优先锚定在片段正下方（按浮窗真实尺寸判断，空间不足自动翻到正上方，左右自动贴合窗口边缘防溢出），宽度约 `420px`，最大高度约 `460px`（超出内部滚动），复用 Quiet `design` 浮层阴影与圆角 token。
   - **关闭方式**：点击阅读区空白处或按 `Esc` 自动保存并收起。
   - **浮窗内功能**：
     - 顶部：5 色高亮快捷圆点（点击即切换颜色并同步 `.md`）+ 「打开读书笔记定位」图标按钮 + 「复制引用」按钮 + 删除按钮（带轻确认/撤销 Toast）；
     - 中部：折叠态 2 行预览原文摘录（可展开看全文）+ **多行批注输入框**（支持即点即写、实时防抖保存并双向同步到 `.md`）；
     - 重叠批注处理：若点击位置命中多条重叠/相邻批注，浮窗顶部显示分页切换器（`1 / 2`）一键切换。

---

## 4. 移动端预留接口设计

基于 Quiet 已有的 `gpui_ios` / `gpui_android` 路线，从第一天就定死以下边界，避免未来移动端返工：

1. **文件与存储抽象（`crates/reader/src/fs.rs`）**：
   - 定义 `trait BookFs: Send + Sync`（`read`, `write`, `exists`, `create_dir_all`, `metadata`），桌面默认桥接 `fdl_core::vfs`，不直接调用 `std::fs`。
2. **无头状态机 API（`crates/reader/src/api.rs`）**：
   ```rust
   pub enum ReaderCommand {
       OpenBook { path: PathBuf },
       GoToSpine(usize),
       GoToAnchor(TextAnchor),
       GoToAnnotation(String),
       SetViewMode(ViewMode),            // Scroll | Paged
       SetTypography(TypographyConfig),  // font, size, line_height, width, theme
       CreateHighlight { anchor: TextAnchor, color: HighlightColor, note: String },
       UpdateAnnotation { id: String, note: Option<String>, color: Option<HighlightColor> },
       DeleteAnnotation { id: String },
       SyncNotesNow,
   }

   pub enum ReaderEvent {
       ChapterLoaded { spine: usize, chapter: Arc<BookChapter> },
       AnnotationsChanged { spine: usize, list: Vec<Annotation> },
       NoteSynced { note_path: PathBuf },
       OpenNoteAt { note_path: PathBuf, ann_id: String },
       Toast(String),
   }
   ```
   所有命令与事件结构体均标注 `#[derive(Serialize, Deserialize)]`，既能被 GPUI 移动端直接调用，也能在需要时零成本通过 UniFFI 暴露给 Swift / Kotlin。
3. **视图层响应式接口（`src/reader/layout.rs`）**：
   - 抽象 `ReaderChromeMode::Desktop | ReaderChromeMode::Compact`（绑定 Quiet 现有的 `theme::compact`）；
   - `AnnotationPopover` 接收 `ChromeMode`：桌面渲染锚定浮窗，Compact 态预留底部半屏抽屉渲染入口；
   - 预留 `TouchSelectionHook` 与 `SafeAreaInsets`，后续接入 `gpui_ios` / `gpui_android` 长按选词与手势翻页时无需改阅读器核心视图。

---

## 5. 上游 `s1dashu/quiet-md` 更新适配策略

| 策略 | 具体落地方式 |
|---|---|
| **代码严格隔离** | 核心引擎在 `crates/reader/`，UI 在 `src/reader/`，不修改 `crates/core/src/editor/` 与 `src/editor/` 的主编辑逻辑 |
| **宿主改动清单极小化** | 仅触碰 ~8 个上游文件、总计 < 150 行（`Cargo.toml`、`store.rs`、`shown.rs`、`app.rs`、`sidebar.rs`、`folder_page.rs`、`search.rs`、`trash.rs`） |
| **分支管理规范** | `main` 分支永远与 `upstream/main` 保持 100% 同步、零自改；所有阅读器开发只在 `feat/epub-reader` 分支进行 |
| **升级工作流** | 上游发版后只需：`git fetch upstream && git checkout main && git merge upstream/main && git checkout feat/epub-reader && git rebase main`，冲突仅可能出现在枚举/路由胶水处 |
| **自动化回归门禁** | `cargo test -p quiet_reader` 独立覆盖解析、锚点、双向同步与 Quiet Markdown 往返兼容性测试，每次 rebase 后跑一遍即可验证完整性 |

---

## 6. 后续功能规划（Phase 2+ Backlog）

按你的要求，以下增强功能先沉淀进文档，一期架构已为它们预留数据结构与扩展位：

| 优先级 | 功能模块 | 预留基础与设计思路 |
|---|---|---|
| **P1** | **书内全文搜索** | 复用 `crates/reader` 章节文本索引，异步扫描 Spine，展示命中上下文片段并点击跳转锚点（支持滚动/分页双模式高亮） |
| **P1** | **多色高亮 + 自定义标签** | `Annotation.tags` 字段已预留；小窗支持输入 `#观点` `#金句` 标签，自动同步写入 `.md` 笔记并在读书笔记/全局搜索按标签筛选 |
| **P1** | **书架封面网格视图** | 复用 Quiet 现有 `folder_page` 文件夹卡片视图，对含 `.epub` 的目录读取提取好的封面图，展示拟真书架卡片与阅读进度条 |
| **P2** | **书签与阅读时长统计** | 在 `.quiet/reader/<book_id>/meta.json` 增加 `bookmarks: Vec<Bookmark>` 与 `reading_sessions` 计时器（窗口活跃时累加），自动汇总展示到读书笔记顶部元信息 |
| **P2** | **阅读器与读书笔记左右分屏** | 点击浮窗「打开读书笔记」时可选在右侧半屏直接打开 Quiet 编辑器对照编辑，修改实时双向联动 |
| **P2** | **词典查词 / AI 划词解释与总结** | 在划词浮条预留插件动作槽位；接入系统词典（macOS Dictionary）及可配置的 LLM API，支持划词一键解释、章节总结并一键追加到该书批注 |
| **P3** | **更多电子书格式扩展** | 依托 `rbook` 的格式无关抽象，后续可扩展支持 PDF 摘录（或调用系统 PDFKit）、MOBI / AZW3 / Markdown 电子书模式 |

---

## 7. 子 Agent 并行实施拆分计划

待你确认本方案后，按 **「阶段 0 冻结契约 → 4 个子 Agent 并行/流水推进 → 联调验收」** 执行：

| 阶段 / 角色 | 负责范围（独占目录，避免互踩） | 交付物与验收标准 |
|---|---|---|
| **阶段 0：契约冻结** | `Cargo.toml`、`crates/reader/` 骨架与公共类型定义 | `BookFs`、`BookChapter`、`TextAnchor`、`Annotation`、`ReaderCommand`/`ReaderEvent` 编译通过 |
| **子 Agent A：EPUB 解析与锚点引擎** | `crates/reader/src/{epub,xhtml,anchor}/` | 集成 `rbook` + `html5ever`，完成 EPUB 2/3 解析、封面/TOC 提取、章节懒加载缓存、稳定锚点定位与全套单测 |
| **子 Agent B：批注存储与双向 `.md` 同步** | `crates/reader/src/{store,note_sync}/` | 完成 `.quiet/reader/` Sidecar 持久化、`读书笔记/<书名>/` 自动创建、Callout 格式正反向双向同步、防回环、冲突保留与 Quiet Markdown 往返单测 |
| **子 Agent C：GPUI 阅读器视图与小窗** | `src/reader/` | 完成滚动/分页双模式切换、排版控制、划词高亮浮条、正文角标/目录徽标/进度条刻度、锚定轻量浮窗原地编辑，以及 `theme::compact` 响应式骨架 |
| **子 Agent D：宿主薄接入与 E2E 验收** | 上游 8 个胶水文件 + 集成测试 | 接入 `DocKind::Book`、`.epub` 列表与打开、`quiet://book/` 深链双向跳转，完成全链路实测（导入 → 翻页切换 → 摘录批注 → 双向改笔记 → 点击小窗展开）与上游 rebase 验证 |

---

> **下一步确认**：请审阅以上设计方案。确认无误后，我即可按第 7 节拆分启动**阶段 0**并分批派发子 Agent 开始开发。
