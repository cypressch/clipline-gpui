//! 预览与编辑浮层：双击编辑、单卡预览、链接备注。


use super::*;
use super::render::link_host;

impl LineView {
    /// 渲染编辑 / 预览浮层；没有打开时返回空列表。
    pub(super) fn render_overlays(
        &mut self,
        lang: crate::shell::i18n::Lang,
        palette: Palette,
        width: Pixels,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        // 编辑浮层（稿纸卡）：双击文字卡 / 右键「编辑内容」后出现。
        if let Some(paper) = self.render_editor(lang, palette, width, height, cx) {
            out.push(paper);
        }
        // 预览弹窗：浅色蒙层 + 居中纸片，按卡片类型切换正文（图片单独走大图）。
        let sheet_w = 640.0f32;
        let sheet_left = ((width.as_f32() - sheet_w) / 2.0).max(24.0);
        // 垂直居中：绳子窗口只有 427 高，贴着绳（≈114）放会让卡片下半截被窗口裁掉。
        // 360 高的卡居中后上下各留 ~33.5，夹子在卡顶再占 15 也放得下。
        let sheet_top = ((height.as_f32() - 360.0) / 2.0).max(15.0);
        self.preview_bounds = if self.preview.is_some() || self.preview_closing.is_some() {
            Some(Bounds {
                origin: point(px(sheet_left), px(sheet_top)),
                size: size(px(sheet_w), px(360.)),
            })
        } else {
            None
        };
        // 预览/大图都关了 → 把解码缓存整块扔掉，内存回到基线。
        // 关闭动画还在跑时先留着，否则收尾那一帧会突然空白；被淘汰/清掉的纹理
        // 统一交给 window 回收 atlas（不回收就是显存只增不减）。
        if self.preview.is_none() && self.preview_closing.is_none() {
            self.images.clear();
        }
        for data in self.images.take_dropped() {
            let _ = window.drop_image(data);
        }
        // 打开与「正在淡出」共用同一段渲染：关掉也要有 140ms 收尾，不能啪一下没了。
        let closing_start = self.preview_closing.map(|(_, start)| start);
        let preview_id = self.preview.or(self.preview_closing.map(|(id, _)| id));
        if let Some(preview_id) = preview_id {
            // 拷一份再动 self：下面要按目标尺寸解码图片（`image_at` 要 &mut self），
            // 隔着 `self.items` 的借用没法调。预览是静态画面，只在重绘时拷一次。
            if let Some(item) = self.items.iter().find(|item| item.id == preview_id).cloned() {
                // 列表里只有 160 字摘要：预览要看全文，按需从库里取一次。
                let body = clipboard::full_text(item.id).unwrap_or_else(|| item.text.clone());
                // 多选的两种形态：全是图片（有缩略图）→ 图片网格；否则文件/文件夹列表。
                let multi = item.kind == clipboard::Kind::File && item.files.len() > 1;
                let multi_images = multi && (item.thumb_path.is_some() || item.image_path.is_some());
                let all_dirs = item.kind == clipboard::Kind::File
                    && !item.files.is_empty()
                    && item.dir_count() == item.files.len();
                let type_label = match item.kind {
                    clipboard::Kind::Text => crate::shell::i18n::t(lang, "text"),
                    clipboard::Kind::Link => crate::shell::i18n::t(lang, "link"),
                    clipboard::Kind::Color => crate::shell::i18n::t(lang, "color"),
                    clipboard::Kind::Image => crate::shell::i18n::t(lang, "image"),
                    // 多选图片在库里是文件卡（带首张缩略图），标题按用户看到的东西说。
                    clipboard::Kind::File if multi_images => crate::shell::i18n::t(lang, "image"),
                    clipboard::Kind::File if all_dirs => crate::shell::i18n::t(lang, "folder"),
                    clipboard::Kind::File => crate::shell::i18n::t(lang, "file"),
                };
                let content: AnyElement = match item.kind {
                    clipboard::Kind::Text => div()
                        .text_sm()
                        .text_color(palette.ink)
                        .overflow_hidden()
                        .child(body.clone())
                        .into_any_element(),
                    clipboard::Kind::Link => {
                        let host = link_host(&body);
                        let panel = div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().text_lg().text_color(palette.ink).child(host))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x2B6CB0))
                                    .overflow_hidden()
                                    .child(body.clone()),
                            );
                        panel.into_any_element()
                    }
                    clipboard::Kind::Color => div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .w_full()
                                .h(px(150.))
                                .bg(parse_hex_color(&body).unwrap_or(palette.ink_soft))
                                .rounded_tl(rs(8.))
                                .rounded_tr(rs(8.))
                                .rounded_bl(rs(8.))
                                .rounded_br(rs(8.)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.ink)
                                .child(body.clone()),
                        )
                        .into_any_element(),
                    // 图片卡不进纸卡：`open_preview` 直接开无边框预览窗（可缩放）。
                    // 这里留一个占位，防止将来有人又把它接回纸卡。
                    clipboard::Kind::Image => div().into_any_element(),
                    clipboard::Kind::File => {
                        if multi_images {
                            // 多选图片：3×2 网格，首屏 6 张，超出的合成「＋N 张」。
                            self.preview_grid(&item, palette, cx)
                        } else if multi {
                            // 文件 / 文件夹多选：32 高列表，顺序 = 粘贴顺序（pos）。
                            preview_rows(&item, lang, palette)
                        } else {
                            // 单选保持原样：一个名字 + 一条路径。
                            let name = item
                                .files
                                .first()
                                .and_then(|path| path.file_name())
                                .map(|name| name.to_string_lossy().to_string())
                                .unwrap_or_default();
                            let path = item
                                .files
                                .first()
                                .map(|path| path.to_string_lossy().to_string())
                                .unwrap_or_default();
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().text_sm().text_color(palette.ink).child(name))
                                .child(div().text_xs().text_color(palette.ink_soft).child(path))
                                .into_any_element()
                        }
                    }
                };
                // 开合动效：打开时从绳上方 28px 落回（180ms ease-out）+ 120ms 淡入；
                // 关闭时上抬 18px（140ms）并淡出。语义是「被风掀起、落回绳上」。
                let (anim_dy, anim_alpha) = if let Some(start) = closing_start {
                    let p = (start.elapsed().as_secs_f32() / 0.14).clamp(0.0, 1.0);
                    (-18.0 * p, 1.0 - p)
                } else if let Some(start) = self.preview_at {
                    let t = start.elapsed().as_secs_f32();
                    let rise = 1.0 - (1.0 - (t / 0.18).clamp(0.0, 1.0)).powi(3);
                    (-28.0 * (1.0 - rise), (t / 0.12).clamp(0.0, 1.0))
                } else {
                    (0.0, 1.0)
                };
                // 预览头部要补的两块（稿子 preview.html）：分类标识 + 备注标识。
                // 分类按「实底色 + 反色点 + 名字截 8 字」画；备注只标「有没有」，全文在正文里的票。
                let preview_cat = item
                    .category_id
                    .and_then(|cid| self.categories.iter().find(|cat| cat.id == cid))
                    .map(|cat| {
                        let name: String = cat.name.chars().take(8).collect();
                        (name, crate::line::category::color_of(cat.color))
                    });
                let preview_note = item
                    .note
                    .clone()
                    .filter(|body| !body.trim().is_empty());
                let preview_sheet = div()
                    .absolute()
                    .left(px(sheet_left))
                    .top(px(sheet_top + anim_dy))
                    .w(px(sheet_w))
                    .h(px(360.))
                    .p(px(22.))
                    .opacity(anim_alpha)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .bg(rgb(0xFFFDFB))
                    .rounded_tl(rs(12.))
                    .rounded_tr(rs(12.))
                    .rounded_bl(rs(12.))
                    .rounded_br(rs(12.))
                    // 预览层不用遮罩：靠阴影把卡片拉开，看起来才不透明白布。
                    .shadow_xl()
                    // 同稿纸卡：纸面要吞掉鼠标，否则背后的卡片照样收到悬停与按下。
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _event, _window, _cx| {
                            this.swallow_blank = true;
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px(px(8.))
                                    .h(px(20.))
                                    .flex()
                                    .items_center()
                                    // 胶囊底：浅强调色，暖白卡面上也能看出边界。
                                    .bg(crate::shell::theme::with_alpha(palette.accent, 30))
                                    .rounded_tl(rs(999.))
                                    .rounded_tr(rs(999.))
                                    .rounded_bl(rs(999.))
                                    .rounded_br(rs(999.))
                                    .text_xs()
                                    .text_color(palette.accent)
                                    .child(type_label),
                            )
                            // 计数胶囊：多选在预览里的第一次显式确认（白底 + 1px 边 + 红字）。
                            .children(multi.then(|| {
                                let unit = if multi_images {
                                    "pics"
                                } else if all_dirs {
                                    "folder"
                                } else if item.dir_count() == 0 {
                                    "file"
                                } else {
                                    "items"
                                };
                                div()
                                    .h(px(20.))
                                    .px(px(8.))
                                    .flex()
                                    .items_center()
                                    .bg(rgb(0xFFFFFF))
                                    .border_1()
                                    .border_color(rgb(0xE7DFD8))
                                    .rounded_tl(rs(999.))
                                    .rounded_tr(rs(999.))
                                    .rounded_bl(rs(999.))
                                    .rounded_br(rs(999.))
                                    .text_size(fs(11.))
                                    .text_color(palette.accent)
                                    .child(crate::shell::i18n::count_pill(lang, item.files.len(), unit))
                            }))
                            // 分类标识：实底色 + 反色 6px 点 + 名字（截 8 字）。没分类就不画。
                            .children(preview_cat.clone().map(|(name, color)| {
                                let base = rgb(color);
                                let light = (color >> 16 & 0xFF) as f32 / 255. * 0.2126
                                    + (color >> 8 & 0xFF) as f32 / 255. * 0.7152
                                    + (color & 0xFF) as f32 / 255. * 0.0722;
                                let dot = if light >= 0.55 {
                                    rgb(0x2E2A2C)
                                } else {
                                    rgb(0xFFFFFF)
                                };
                                div()
                                    .h(px(20.))
                                    .pl(px(7.))
                                    .pr(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .bg(base)
                                    .rounded_tl(rs(999.))
                                    .rounded_tr(rs(999.))
                                    .rounded_bl(rs(999.))
                                    .rounded_br(rs(999.))
                                    .text_size(fs(11.))
                                    .text_color(if light >= 0.55 {
                                        rgb(0x2E2A2C)
                                    } else {
                                        rgb(0xFFFFFF)
                                    })
                                    .child(div().w(px(6.)).h(px(6.)).bg(dot)
                                        .rounded_tl(rs(999.)).rounded_tr(rs(999.))
                                        .rounded_bl(rs(999.)).rounded_br(rs(999.)))
                                    .child(name)
                            }))
                            // 备注标识：白底票根 + 1px 边 + ❝，只回答「有没有」。没备注就不画。
                            // 标题用的 ❝ 跟卡片便签条那个图标一致（原来是 ✎，与「编辑内容」撞车）。
                            .children(preview_note.is_some().then(|| {
                                div()
                                    .h(px(20.))
                                    .pl(px(7.))
                                    .pr(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .bg(rgb(0xFFFFFF))
                                    .border_1()
                                    .border_color(rgb(0xE7DFD8))
                                    .rounded_tl(rs(999.))
                                    .rounded_tr(rs(999.))
                                    .rounded_bl(rs(999.))
                                    .rounded_br(rs(999.))
                                    .text_size(fs(11.))
                                    .text_color(palette.ink_soft)
                                    .child(div().text_size(fs(10.)).text_color(palette.accent).child("❝"))
                                    .child("备注")
                            }))
                            // 来源：图标 + 「名字 · 时间」。以前只画了文字，右上角看着像缺一块。
                            // 图标跟卡片左下角那枚同一个取法（source_icon 是内存里的图路径），
                            // 没图标的应用退回一个小圆点，不留空位。
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(match item.source_icon.clone() {
                                        Some(path) => div()
                                            .w(px(14.))
                                            .h(px(14.))
                                            .overflow_hidden()
                                            .rounded_tl(rs(3.))
                                            .rounded_tr(rs(3.))
                                            .rounded_bl(rs(3.))
                                            .rounded_br(rs(3.))
                                            .child(
                                                img(path)
                                                    .w_full()
                                                    .h_full()
                                                    .object_fit(ObjectFit::Cover),
                                            )
                                            .into_any_element(),
                                        None => div()
                                            .w(px(14.))
                                            .h(px(14.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .bg(palette.panel)
                                            .rounded_tl(rs(3.))
                                            .rounded_tr(rs(3.))
                                            .rounded_bl(rs(3.))
                                            .rounded_br(rs(3.))
                                            .child(
                                                div()
                                                    .w(px(6.))
                                                    .h(px(6.))
                                                    .bg(palette.ink_soft)
                                                    .rounded_tl(rs(2.))
                                                    .rounded_tr(rs(2.))
                                                    .rounded_bl(rs(2.))
                                                    .rounded_br(rs(2.)),
                                            )
                                            .into_any_element(),
                                    })
                                    .child(
                                        div().text_xs().text_color(palette.ink_soft).child(format!(
                                            "{} · {}",
                                            item.source.clone().unwrap_or_default(),
                                            timefmt::day_and_time(item.ts)
                                        )),
                                    ),
                            )
                            .child(div().flex_1())
                            // 右上角关闭
                            .child(
                                div()
                                    .id(ElementId::Name("preview-close-x".into()))
                                    .w(px(24.))
                                    .h(px(24.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_tl(rs(999.))
                                    .rounded_tr(rs(999.))
                                    .rounded_bl(rs(999.))
                                    .rounded_br(rs(999.))
                                    .text_sm()
                                    .text_color(palette.ink_soft)
                                    .hover(|s| s.bg(rgb(0xF3F0EE)))
                                    .cursor_pointer()
                                    .child("✕")
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _event, _window, _cx| {
                                            this.swallow_blank = true;
                                        }),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_preview(cx);
                                    })),
                            ),
                    )
                    // 正文区：固定 360 高、宽 596（640 − 2×22），长内容靠滚，不靠变高——
                    // 命中矩形与布局都稳定。滚轮在预览打开时只作用在这里（外层已提前 return）。
                    .child(
                        div()
                            .id(ElementId::Name("preview-body".into()))
                            .flex_1()
                            .min_h(px(0.))
                            .w_full()
                            .overflow_y_scroll()
                            .child(content),
                    )
                    // 备注票（稿子 preview.html）：**常驻预览卡底部**，不跟着正文长度跑。
                    // 放在正文滚动区之外、页脚之上，作为 flex 列里紧挨 body 的兄弟：body 是
                    // flex_1 + min_h(0)，正文再多也只会在上面自己滚，永远压不到这张票；
                    // 反过来票也不挤正文（flex_shrink_0）。用户报的「随内容动态调节、互相遮挡」
                    // 就是旧写法的根因——票当时是长在 body 滚动区里的。
                    .children(preview_note.clone().map(|body| {
                        let text: String = body.chars().take(90).collect();
                        let more = body.chars().count() > 90;
                        div()
                            .flex_shrink_0()
                            .px(px(10.))
                            .py(px(6.))
                            .w_full()
                            .bg(rgb(0xFFFFFF))
                            .border_1()
                            .border_color(rgb(0xE7DFD8))
                            .border_l_3()
                            .text_size(fs(12.))
                            .line_height(px(18.))
                            .text_color(palette.ink)
                            .child(if more {
                                format!("{text}…")
                            } else {
                                text
                            })
                    }))
                    // 底部 28px 渐隐：暗示「下面还有」。
                    // 这层是全宽矩形，必须自己按卡片相同的半径收圆：否则它会把卡片底部
                    // 两个圆角整块盖成直角（全不透明端 #FFFDFB 直接铺到边界框的角上）。
                    .child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .right(px(0.))
                            .bottom(px(0.))
                            .h(px(28.))
                            .rounded_bl(rs(12.))
                            .rounded_br(rs(12.))
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(rgba(0xFFFDFB00), 0.),
                                linear_color_stop(rgba(0xFFFDFBFF), 1.),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id(ElementId::Name("preview-pin".into()))
                                    .h(px(28.))
                                    .px_3()
                                    .flex()
                                    .items_center()
                                    .rounded_tl(rs(999.))
                                    .rounded_tr(rs(999.))
                                    .rounded_bl(rs(999.))
                                    .rounded_br(rs(999.))
                                    .text_xs()
                                    .text_color(palette.ink_soft)
                                    .hover(|s| s.bg(rgb(0xF3F0EE)))
                                    .cursor_pointer()
                                    .child(if item.pinned { "★ 收藏" } else { "☆ 收藏" })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _event, _window, _cx| {
                                            this.swallow_blank = true;
                                        }),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(id) = this.preview {
                                            let new_state = clipboard::toggle_pin(id);
                                            if let Some(item) =
                                                this.items.iter_mut().find(|item| item.id == id)
                                            {
                                                item.pinned = new_state;
                                            }
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(div().flex_1())
                            // 多选页脚：主按钮变「全部复制（N）」，单张习惯降为右侧「复制第一项」；
                            // 全是文件夹时再多一颗「打开第一个」（Win32 外壳打开，不自己碰 GPUI）。
                            .children(multi.then(|| {
                                let count = item.files.len();
                                let unit = if multi_images {
                                    "pics"
                                } else if all_dirs {
                                    "folder"
                                } else if item.dir_count() == 0 {
                                    "file"
                                } else {
                                    "items"
                                };
                                let mut buttons = div().flex().items_center().gap_2();
                                if all_dirs {
                                    let target = item.files.first().cloned();
                                    buttons = buttons.child(
                                        div()
                                            .id(ElementId::Name("preview-open-first".into()))
                                            .h(px(28.))
                                            .px_3()
                                            .flex()
                                            .items_center()
                                            .rounded_tl(rs(999.))
                                            .rounded_tr(rs(999.))
                                            .rounded_bl(rs(999.))
                                            .rounded_br(rs(999.))
                                            .text_xs()
                                            .text_color(palette.ink_soft)
                                            .hover(|s| s.bg(rgb(0xF3F0EE)))
                                            .cursor_pointer()
                                            .child(crate::shell::i18n::t(lang, "open_first"))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _event, _window, _cx| {
                                                    this.swallow_blank = true;
                                                }),
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(path) = target.clone() {
                                                    if let Err(err) =
                                                        crate::platform::shell_open::open_path(&path)
                                                    {
                                                        eprintln!("打开文件夹失败：{err}");
                                                    }
                                                }
                                                this.swallow_blank = true;
                                                cx.notify();
                                            })),
                                    );
                                }
                                buttons
                                    .child(
                                        div()
                                            .id(ElementId::Name("preview-copy-first".into()))
                                            .h(px(28.))
                                            .px_3()
                                            .flex()
                                            .items_center()
                                            .rounded_tl(rs(999.))
                                            .rounded_tr(rs(999.))
                                            .rounded_bl(rs(999.))
                                            .rounded_br(rs(999.))
                                            .text_xs()
                                            .text_color(palette.ink_soft)
                                            .hover(|s| s.bg(rgb(0xF3F0EE)))
                                            .cursor_pointer()
                                            .child(crate::shell::i18n::t(lang, "copy_first"))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _event, _window, _cx| {
                                                    this.swallow_blank = true;
                                                }),
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(id) = this.preview {
                                                    if let Some(item) = this
                                                        .items
                                                        .iter()
                                                        .find(|item| item.id == id)
                                                    {
                                                        if let Some(path) = item.files.first() {
                                                            if clipboard::copy_files(&[path.clone()])
                                                                .is_ok()
                                                            {
                                                                this.record_card_copy(&[item.id], cx);
                                                            }
                                                        }
                                                    }
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id(ElementId::Name("preview-copy-all".into()))
                                            .h(px(28.))
                                            .px_3()
                                            .flex()
                                            .items_center()
                                            .rounded_tl(rs(999.))
                                            .rounded_tr(rs(999.))
                                            .rounded_bl(rs(999.))
                                            .rounded_br(rs(999.))
                                            .bg(palette.accent)
                                            .text_xs()
                                            .text_color(rgb(0xFFFFFF))
                                            .cursor_pointer()
                                            .child(format!(
                                                "{}（{}）",
                                                crate::shell::i18n::t(lang, "copy_all"),
                                                crate::shell::i18n::count_pill(lang, count, unit)
                                            ))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _event, _window, _cx| {
                                                    this.swallow_blank = true;
                                                }),
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(id) = this.preview {
                                                    if let Some(item) = this
                                                        .items
                                                        .iter()
                                                        .find(|item| item.id == id)
                                                        .cloned()
                                                    {
                                                        this.copy_item(&item, cx);
                                                    }
                                                }
                                                cx.notify();
                                            })),
                                    )
                            }))
                            // 单张：保持原来的「复制」按钮（走 copy_item，各类型各自处理）。
                            .children((!multi).then(|| {
                                div()
                                    .id(ElementId::Name("preview-copy".into()))
                                    .h(px(28.))
                                    .px_3()
                                    .flex()
                                    .items_center()
                                    .rounded_tl(rs(999.))
                                    .rounded_tr(rs(999.))
                                    .rounded_bl(rs(999.))
                                    .rounded_br(rs(999.))
                                    .bg(palette.accent)
                                    .text_xs()
                                    .text_color(rgb(0xFFFFFF))
                                    .cursor_pointer()
                                    .child(crate::shell::i18n::t(lang, "copy"))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _event, _window, _cx| {
                                            this.swallow_blank = true;
                                        }),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(id) = this.preview {
                                            if let Some(item) = this
                                                .items
                                                .iter()
                                                .find(|item| item.id == id)
                                                .cloned()
                                            {
                                                this.copy_item(&item, cx);
                                            }
                                        }
                                        cx.notify();
                                    }))
                            })),
                    );
                out.push(
                    div()
                        .absolute()
                        .inset_0()
                        // 透明遮罩：只负责接“点外面关闭”，不再铺一层浅白底色。
                        // occlude 必须有：gpui 的 hit_test 不带 BlockMouse 时会把下层命中盒全收上来，
                        // 遮罩只能“顺带关预览”，卡片照样收到按下（预览后面还能点、还能复制）。
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                                // 只有点到预览卡外面才关闭；卡片内点击一律保留。
                                // 这一下归遮罩：记号给根层，别再让它当成“点空白”把整根绳子收了。
                                this.swallow_blank = true;
                                let inside = this
                                    .preview_bounds
                                    .map(|bounds| bounds.contains(&event.position))
                                    .unwrap_or(false);
                                if !inside {
                                    this.close_preview(cx);
                                }
                            }),
                        )
                        .child(preview_sheet)
                        // 夹子画在卡片之后：卡顶正中，跟着开合动画一起位移与淡入淡出。
                        // 预览卡用专属夹 B（铜环皮舌 30×44），不跟款式设置：
                        // 环心＝绳＝纸顶 +2 → 640 宽时 left 305、top −13。
                        // 夹子上半截在纸外，按位置判断会被当成「点外面」关掉预览，
                        // 所以这里必须把按下拦下来（不传给它爹那层遮罩）。
                        .child(
                            div()
                                .absolute()
                                .left(px(sheet_left + 305.0))
                                .top(px(sheet_top + anim_dy - 13.0))
                                .opacity(anim_alpha)
                                .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                                    cx.stop_propagation();
                                })
                                .child(super::clip::preview_clip(palette)),
                        )
                        .into_any_element(),
                );
            }
        }

        out.into_iter()
            .map(|element| element.into_any_element())
            .collect()
    }
}

/// 一条 4-4 虚线：GPUI 没有 dashed 边框，用 4px 小段拼（宽 616 就是 77 段）。
fn dashed_line(width: f32, color: Rgba) -> AnyElement {
    let mut row = div().h(px(1.)).w(px(width)).flex().gap(px(4.));
    for _ in 0..(width / 8.0).floor().max(0.0) as usize {
        row = row.child(div().w(px(4.)).h(px(1.)).bg(color));
    }
    row.into_any_element()
}

impl LineView {
    /// 渲染「编辑内容」稿纸卡：640×300 居中，横格 + 红边线 + 上下两条虚线缝边。
    ///
    /// 稿：design/clipline-rope/edit.html。纸感三件套＝横格、红边线、两条虚线缝边，
    /// 左上角留空、不放任何装饰件。横格间距取 Textarea 的**实测行高**，不靠拍数。
    fn render_editor(
        &mut self,
        lang: crate::shell::i18n::Lang,
        palette: Palette,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = self.editing?;
        let item = self.items.iter().find(|item| item.id == id)?.clone();
        // 「减少动效」时下沉得更轻（设计稿：普通 3px / reduced 2px）。
        let reduced_motion = app_state::read(cx).settings.reduced_motion;
        // 纸面尺寸与位置（稿里 920 窗口 → left 140 / top 63）。
        const PAPER_W: f32 = 640.0;
        const PAPER_H: f32 = 300.0;
        let left = ((width.as_f32() - PAPER_W) / 2.0).max(8.0);
        let top = ((height.as_f32() - PAPER_H) / 2.0).max(8.0);
        // editor_bounds 必须与纸同尺寸：点纸外关闭靠它判断。
        self.editor_bounds = Some(Bounds {
            origin: point(px(left), px(top)),
            size: size(px(PAPER_W), px(PAPER_H)),
        });

        // 开合：出现落 8px / 120ms + 90ms 淡入；关闭上抬 6px / 90ms；
        // 保存成功则是「按下去记住」：整体下沉（普通 3px / 减少动效 2px）再 ease-out 回落到 0，160ms。
        // 为什么不是上扬：稿纸整张盖住正中三张卡，上扬在那个位置读作「页面被顶起来」；
        // 下沉回落是「捏一下」里唯一 100% 可见的那一层。
        let (dy, alpha) = match self.editor_closing {
            Some(start) => {
                let p = (start.elapsed().as_secs_f32() / 0.09).clamp(0.0, 1.0);
                (-6.0 * p, 1.0 - p)
            }
            None => {
                let t = self
                    .editor_at
                    .map(|start| start.elapsed().as_secs_f32())
                    .unwrap_or(1.0);
                let rise = ease_out(t / 0.12);
                let sink_depth = if reduced_motion { 2.0 } else { 3.0 };
                let sink = self
                    .editor_saved
                    .map(|start| {
                        let p = (start.elapsed().as_secs_f32() / 0.16).clamp(0.0, 1.0);
                        // 正数 = 往下沉，随 ease-out 回落到 0。
                        sink_depth * (1.0 - ease_out(p))
                    })
                    .unwrap_or(0.0);
                (-8.0 * (1.0 - rise) + sink, (t / 0.09).clamp(0.0, 1.0))
            }
        };

        // 正文状态：字数、超限、是否有改动；横格间距取实测行高（首帧布局前回落到 22）。
        let value = self.editor.read(cx).value().to_string();
        let count = value.chars().count();
        let over = count.saturating_sub(EDIT_LIMIT);
        let dirty = value != self.editing_original;
        let line_height = self.editor.read(cx).line_height().unwrap_or_else(|| fs(22.));
        let step = line_height.as_f32().max(1.0);

        let type_label = match item.kind {
            clipboard::Kind::Text => crate::shell::i18n::t(lang, "text"),
            clipboard::Kind::Link => crate::shell::i18n::t(lang, "link"),
            clipboard::Kind::Color => crate::shell::i18n::t(lang, "color"),
            clipboard::Kind::Image => crate::shell::i18n::t(lang, "image"),
            clipboard::Kind::File => crate::shell::i18n::t(lang, "file"),
        };
        // 字数：超限时变红并带「超出 N」；默认灰。
        let count_text = if over == 0 {
            format!("{count} {}", crate::shell::i18n::t(lang, "chars"))
        } else {
            format!(
                "{count} {} · {} {over}",
                crate::shell::i18n::t(lang, "chars"),
                crate::shell::i18n::t(lang, "over_by")
            )
        };
        let count_color = if over == 0 { rgb(0xA79E99) } else { rgb(0xC0352B) };

        // 左下角状态：有 Esc 二次确认提示优先，其次「未保存」。
        let status: Option<&'static str> = if self.editor_esc_warn.is_some() {
            Some(crate::shell::i18n::t(lang, "discard_hint"))
        } else if dirty {
            Some(crate::shell::i18n::t(lang, "unsaved"))
        } else {
            None
        };

        // 纸面：白纸 + 两层投影；聚焦时再加 2px accent@20 的环（阴影环，不占布局）。
        let mut paper = div()
            .absolute()
            .left(px(left))
            .top(px(top + dy))
            .w(px(PAPER_W))
            .h(px(PAPER_H))
            .opacity(alpha)
            .bg(rgb(0xFFFFFF))
            .rounded_tl(rs(12.))
            .rounded_tr(rs(12.))
            .rounded_bl(rs(12.))
            .rounded_br(rs(12.))
            .shadow(vec![
                BoxShadow::new(
                    px(0.),
                    px(0.),
                    Hsla::from(crate::shell::theme::with_alpha(palette.accent, 51)),
                )
                .blur_radius(px(0.))
                .spread_radius(px(2.)),
                BoxShadow::new(px(0.), px(12.), Hsla::from(rgba(0x3E342E33))).blur_radius(px(32.)),
                BoxShadow::new(px(0.), px(2.), Hsla::from(rgba(0x3E342E1A))).blur_radius(px(6.)),
            ])
            // 纸面必须挡住背后的卡片：不带 occlude 时 gpui 会把命中列表里纸后面的
            // 卡片一起派发事件——在稿纸上按住左键框选文字会顶到卡片（悬停上浮 6px、
            // 还会武装 drag_origin 启动 OLE 拖出，模态循环直接把程序卡死闪退）。
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, _cx| {
                    this.swallow_blank = true;
                }),
            );

        // ── 头部 h40：类型胶囊 + 字数 + ✕ ──
        let head = div()
            .absolute()
            .left(px(20.))
            .right(px(20.))
            .top(px(0.))
            .h(px(40.))
            .flex()
            .items_center()
            .child(
                div()
                    .h(px(20.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .bg(crate::shell::theme::with_alpha(palette.accent, 30))
                    .rounded_tl(rs(999.))
                    .rounded_tr(rs(999.))
                    .rounded_bl(rs(999.))
                    .rounded_br(rs(999.))
                    .text_size(fs(11.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.accent)
                    .child(type_label),
            )
            .child(
                div()
                    .ml_auto()
                    .mr(px(12.))
                    .text_size(fs(11.))
                    .text_color(count_color)
                    .child(count_text),
            )
            .child(
                div()
                    .id(ElementId::Name("edit-close".into()))
                    .w(px(24.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_tl(rs(8.))
                    .rounded_tr(rs(8.))
                    .rounded_bl(rs(8.))
                    .rounded_br(rs(8.))
                    .text_size(fs(12.))
                    .text_color(rgb(0x6F666B))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0xF4F1EF)))
                    .child("✕")
                    .on_click(cx.listener(|this, _, _, cx| this.close_editor(cx))),
            )
            // 头部下沿的缝边虚线（左右各缩 12）。
            .child(
                div()
                    .absolute()
                    .left(px(-8.))
                    .right(px(-8.))
                    .top(px(40.))
                    .child(dashed_line(PAPER_W - 24.0, rgb(0xEDE8E4))),
            );
        paper = paper.child(head);

        // ── 正文：横格（间距 = 实测行高）+ 红边线 + Textarea + 底部渐隐 ──
        let rows = (188.0 / step).ceil() as usize;
        let mut rules = div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .top(px(0.))
            .h(px(188.));
        for index in 0..rows {
            rules = rules.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .top(px(index as f32 * step))
                    .h(px(1.))
                    .bg(rgb(0xF1EBE5)),
            );
        }
        let body = div()
            .absolute()
            .left(px(20.))
            .right(px(20.))
            .top(px(52.))
            .h(px(188.))
            .overflow_hidden()
            .child(rules)
            // 稿纸红边线：距纸左 44（正文容器 left 20 + 24）。
            .child(
                div()
                    .absolute()
                    .left(px(24.))
                    .top(px(-4.))
                    .bottom(px(0.))
                    .w(px(1.))
                    .bg(crate::shell::theme::with_alpha(palette.accent, 66)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.))
                    .right(px(0.))
                    .top(px(0.))
                    .bottom(px(0.))
                    .child(
                        Textarea::new(&self.editor)
                            .appearance(false)
                            .bordered(false)
                            .text_size(fs(13.))
                            .line_height(rems(1.375))
                            .text_color(palette.ink)
                            .w_full()
                            .h_full(),
                    ),
            )
            // 底部 20px 渐隐：暗示「下面还有」。
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(0.))
                    .h(px(20.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba(0xFFFFFF00), 0.),
                        linear_color_stop(rgba(0xFFFFFFFF), 1.),
                    )),
            );
        paper = paper.child(body);

        // ── 底部 h60：状态 + 取消 / 保存 ──
        let mut foot = div()
            .absolute()
            .left(px(20.))
            .right(px(20.))
            .bottom(px(0.))
            .h(px(60.))
            .flex()
            .items_center()
            .child(
                div()
                    .absolute()
                    .left(px(-8.))
                    .right(px(-8.))
                    .top(px(0.))
                    .child(dashed_line(PAPER_W - 24.0, rgb(0xEDE8E4))),
            );
        if let Some(text) = status {
            foot = foot
                .child(
                    div()
                        .w(px(6.))
                        .h(px(6.))
                        .mr(px(6.))
                        .bg(palette.accent)
                        .rounded_tl(rs(999.))
                        .rounded_tr(rs(999.))
                        .rounded_bl(rs(999.))
                        .rounded_br(rs(999.)),
                )
                .child(div().text_size(fs(10.5)).text_color(rgb(0xA79E99)).child(text));
        }
        // 取消：ghost 胶囊。
        let cancel = div()
            .id(ElementId::Name("edit-cancel".into()))
            .h(px(30.))
            .px(px(14.))
            .flex()
            .items_center()
            .rounded_tl(rs(999.))
            .rounded_tr(rs(999.))
            .rounded_bl(rs(999.))
            .rounded_br(rs(999.))
            .text_size(fs(13.))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(rgb(0x6F666B))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0xF4F1EF)))
            .child(crate::shell::i18n::t(lang, "cancel"))
            .on_click(cx.listener(|this, _, _, cx| this.close_editor(cx)));
        // 保存：三态——已保存（600ms）→ 有改动可点 → 无改动/超限置灰。
        let saved_flash = self.editor_saved.is_some();
        let save_enabled = dirty && over == 0;
        let mut save = div()
            .id(ElementId::Name("edit-save".into()))
            .h(px(30.))
            .px(px(16.))
            .flex()
            .items_center()
            .rounded_tl(rs(999.))
            .rounded_tr(rs(999.))
            .rounded_bl(rs(999.))
            .rounded_br(rs(999.))
            .text_size(fs(13.));
        if saved_flash {
            save = save
                .bg(crate::shell::theme::with_alpha(palette.accent, 31))
                .text_color(palette.accent)
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(crate::shell::i18n::t(lang, "saved_ok"));
        } else if save_enabled {
            save = save
                .bg(palette.accent)
                .text_color(rgb(0xFFFFFF))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .cursor_pointer()
                .child(crate::shell::i18n::t(lang, "save"))
                .on_click(cx.listener(|this, _, _, cx| this.save_edit(cx)));
        } else {
            save = save
                .bg(rgb(0xF4F1EF))
                .text_color(rgb(0xA79E99))
                .child(crate::shell::i18n::t(lang, "save"));
        }
        foot = foot
            .child(div().flex_1())
            .child(cancel)
            .child(div().w(px(8.)))
            .child(save);
        paper = paper.child(foot);

        Some(paper.into_any_element())
    }
}

// ── 多选预览（design/clipline-rope/multi.html 三）────────────────────
//
// 绳上只露第一张，预览是「看到整叠」的唯一入口：图片走 3×2 网格，
// 文件 / 文件夹走 32 高列表，首屏 6 格 / 6 行，超出的合成一格「＋N」。

/// 网格格位宽（稿：190×118，间隙 8）。
const GRID_CELL_W: f32 = 190.0;
/// 网格格位高（缩略图 96 + 名称约 22）。
const GRID_CELL_H: f32 = 118.0;
/// 网格间隙。
const GRID_GAP: f32 = 8.0;
/// 列表行高。
const ROW_H: f32 = 32.0;
/// 网格一次最多画多少格。
///
/// 预览正文本身可滚，所以不再像稿里那样截断到 6 格（用户报「超过 6 张看不到剩下的」）；
/// 但一次铺几百张纹理没必要，超过这个数只画前这么多格（剩下的靠「全部复制」或大图查看）。
const MAX_GRID: usize = 48;

/// 图片网格要几行（3 列）。单测用它核对「7 张不再被截成 2 行」。
#[cfg(test)]
fn grid_rows(total: usize) -> usize {
    total.min(MAX_GRID).div_ceil(3)
}

/// 网格格位里图本身的尺寸：格 190 宽 × 图 96 高（见 `preview_grid`）。
const GRID_IMG_W: f32 = 190.0;
/// 网格图高（格位高 118 − 名称行约 22）。
const GRID_IMG_H: f32 = 96.0;
/// 给 150%/200% 缩放留的余量：解码尺寸 = 显示尺寸 × 这个倍数。
const PIXEL_RATIO: f32 = 2.0;
/// 网格图的解码目标宽（190 × 2）。
const GRID_IMG_PX_W: u32 = (GRID_IMG_W * PIXEL_RATIO) as u32;
/// 网格图的解码目标高（96 × 2）。
const GRID_IMG_PX_H: u32 = (GRID_IMG_H * PIXEL_RATIO) as u32;

/// 有图就画图，没图就留一块同尺寸的占位。
///
/// 解码在后台线程，打开预览的第一帧通常还没好；占位保持尺寸，
/// 图到了再替上去，布局不会跳。
fn image_el(data: Option<std::sync::Arc<RenderImage>>, width: f32, height: f32, radius: f32) -> AnyElement {
    match data {
        Some(data) => img(data)
            .w(px(width))
            .h(px(height))
            .object_fit(ObjectFit::Contain)
            .rounded(rs(radius))
            .into_any_element(),
        None => div().w(px(width)).h(px(height)).into_any_element(),
    }
}

impl LineView {
    /// 取一张「按目标尺寸解好」的图；没解好就派一次后台解码，本帧先返回 None。
    ///
    /// 关键点：不走 gpui 的 `img(路径)`——它的解码结果进了 `App.loading_assets`
    /// 就再也不会释放，20 张原图的网格实测常驻 259MB。
    pub(super) fn image_at(
        &mut self,
        path: &std::path::Path,
        max_w: u32,
        max_h: u32,
        cx: &mut Context<Self>,
    ) -> Option<std::sync::Arc<RenderImage>> {
        let key: peekimg::Key = (path.to_path_buf(), max_w, max_h);
        self.images
            .render_get(key, |view: &mut Self| &mut view.images, cx)
    }
}

impl LineView {
/// 图片多选：3 列网格（格 190×118，间隙 8），画到 `MAX_GRID` 为止，其余靠正文滚动。
fn preview_grid(
    &mut self,
    item: &clipboard::ClipItem,
    palette: Palette,
    cx: &mut Context<Self>,
) -> AnyElement {
    let shown = item.files.len().min(MAX_GRID);
    let mut rows = div().flex().flex_col().gap(px(GRID_GAP));
    for row_start in (0..shown).step_by(3) {
        let mut cells = div().flex().gap(px(GRID_GAP));
        for index in row_start..(row_start + 3).min(shown) {
            let path = item.files[index].clone();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            // 解码目标就是格位尺寸×2（190×96 → 380×192），**不碰原图全尺寸**：
            // 以前这里是 `img(原文件路径)`，20 张图一铺就常驻 259MB。
            // 首格优先用已落盘的 300px 缩略图（小、解得快），它比目标还小，不会放大。
            let source = if index == 0 {
                item.thumb_path.as_deref().unwrap_or(&path)
            } else {
                path.as_path()
            };
            let data = self.image_at(source, GRID_IMG_PX_W, GRID_IMG_PX_H, cx);
            // 点格子的回调要带着「这张卡的元数据」（来源/时间/粘贴次数），
            // 所以先把卡片 id 记下，点击时再从内存列表里取一份（列表可能已经刷新）。
            let open_path = path.clone();
            let card_id = item.id;
            cells = cells.child(
                div()
                    .id(ElementId::Name(format!("preview-cell-{index}").into()))
                    .w(px(GRID_CELL_W))
                    .h(px(GRID_CELL_H))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .cursor_pointer()
                    // 点格子 = 进无边框预览卡（独立窗口，可缩放）。
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let cell = open_path.clone();
                        let target = match this.items.iter().find(|item| item.id == card_id) {
                            Some(item) => crate::preview::Target::of_cell(item, cell),
                            // 卡片已经被删：只剩文件路径也照样能看。
                            None => crate::preview::Target {
                                path: cell,
                                name: String::new(),
                                source: None,
                                ts: crate::storage::db::now_ms(),
                                paste_count: 0,
                            },
                        };
                        crate::preview::open(target, cx);
                    }))
                    .child(
                        div()
                            .w_full()
                            .h(px(96.))
                            .overflow_hidden()
                            // 格子底色：Contain 时两侧/上下的留白靠它兜住（稿：「格子底 #F3F0EE」）。
                            .bg(rgb(0xF3F0EE))
                            .rounded_tl(rs(8.))
                            .rounded_tr(rs(8.))
                            .rounded_bl(rs(8.))
                            .rounded_br(rs(8.))
                            .child(
                                // 尺寸写死 + Contain：Cover 会让位图溢出格子，
                                // gpui 的 overflow_hidden 只按矩形裁，溢出方向那两角会被裁成直角。
                                image_el(data, GRID_IMG_W, GRID_IMG_H, 8.),
                            ),
                    )
                    .child(
                        div()
                            .text_size(fs(10.))
                            .text_color(palette.ink_soft)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(name),
                    ),
            );
        }
        rows = rows.child(cells);
    }
    rows.into_any_element()
}

}

/// 文件 / 文件夹多选：32 高列表（图标 20×24 + 名称 + 类型 + 所在目录），首屏 6 行。
///
/// 顺序就是 `files` 的顺序（= `item_file.pos`，用户的粘贴顺序），不排序、不分组。
/// 不带大小：库里没有 size 列，逐行 stat 会卡。
fn preview_rows(
    item: &clipboard::ClipItem,
    lang: crate::shell::i18n::Lang,
    palette: Palette,
) -> AnyElement {
    let mut list = div().flex().flex_col().w_full();
    // 行数不截断：正文区本身可滚，藏掉第 7 行等于让人以为只有 6 个。
    for (index, path) in item.files.iter().enumerate() {
        let is_dir = item.dir_flags.get(index).copied().unwrap_or(false);
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        let kind_label = if is_dir {
            crate::shell::i18n::t(lang, "dir_label").to_string()
        } else {
            fileicon::ext_label(path)
        };
        let parent = path
            .parent()
            .map(|parent| parent.display().to_string())
            .unwrap_or_default();
        list = list.child(
            div()
                .h(px(ROW_H))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(fileicon::row_icon(fileicon::Family::of_path(path, is_dir)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_sm()
                        .text_color(palette.ink)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(name),
                )
                .child(
                    div()
                        .text_size(fs(10.))
                        .text_color(palette.ink_soft)
                        .child(kind_label),
                )
                .child(
                    // 目录靠右：中段省略、靠尾对齐，长路径不会把名称挤没。
                    div()
                        .w(px(180.))
                        .text_size(fs(10.))
                        .text_color(rgb(0xA79E99))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(parent),
                )
                // 行分隔：稿里每行 32 高含 1px 底线（之前那个 0 宽占位什么都画不出来）。
                .border_b_1()
                .border_color(rgb(0xEFE9E4)),
        );
    }
    // 首屏只画 6 行，其余靠正文区滚动查看（设计稿：首屏 6 行 + 底部渐隐），
    // 不再额外加一行「＋N 项」——正文本来就能滚到底，多一行纯属重复报数。
    list.into_any_element()
}

#[cfg(test)]
mod tests {
    // 显式导入：use super::* 会把整个 line 模块的类型拖进来，测试宏展开会爆递归上限。
    use super::{grid_rows, MAX_GRID};

    /// 网格不再截断到 6 格：7 张要 3 行（第 7 张在第 3 行），只有 `MAX_GRID` 封顶。
    #[test]
    fn grid_rows_do_not_stop_at_six() {
        assert_eq!(grid_rows(0), 0);
        assert_eq!(grid_rows(3), 1);
        assert_eq!(grid_rows(6), 2);
        assert_eq!(grid_rows(7), 3, "7 张必须有第 3 行，否则第 7 张永远看不到");
        assert_eq!(grid_rows(9), 3);
        assert_eq!(grid_rows(128), MAX_GRID.div_ceil(3));
    }
}

