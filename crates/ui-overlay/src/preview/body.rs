//! 预览纸窗的正文与复制动作。
use clip_core::model::{ClipItem, Kind};
use clip_win::timefmt;
use gpui_kit::{*,component::input::InputState,prelude::FluentBuilder as _};
use gpui_kit::base::{Scrollbar, ScrollbarHandle, ScrollbarMode};
use ui_card::{cards::parse_hex_color, fileicon, peekimg};
use ui_kit::{app_state, i18n::self, overlay::PreviewTarget, theme::{Palette, ThemeId, rs}};

use super::{code, info::{self, ContentStats}, json, window::{Paper, Shell}};

#[derive(Clone, Copy)]
enum CopyFormat {
    Original,
    FirstFile, File(usize), Path(usize), Locate(usize), Check,
    CompactJson,
    PrettyJson,
}

pub struct PreviewPaper {
    item: ClipItem,
    body: SharedString,
    json: Option<json::Snapshot>,
    json_expanded: bool,
    code_picker: bool, search:Option<Entity<InputState>>, grid:Option<bool>, files:Option<Vec<Option<u64>>>, checking:bool, valid_files:bool, epoch:u64,
    code_colors: code::PreviewColors,
    body_scroll: ScrollHandle,
    json_scroll: UniformListScrollHandle,
    stats: ContentStats,
    times: info::CardTimes,
    category: Option<(String, u32)>,
    images: peekimg::ImageCache,
    font_size: f32,
    details:bool, pub on_edit:Option<Box<dyn Fn(u64,&mut App)>>,
    on_copy: Box<dyn Fn(u64, &mut App)>,
}

impl PreviewPaper {
    pub fn new(item: ClipItem, category: Option<(String, u32)>, updated_at: Option<i64>, on_copy: impl Fn(u64, &mut App) + 'static) -> Self {
        let body = match item.kind {
            Kind::File | Kind::Image => String::new(),
            _ => clip_store::history::full_text(item.id).unwrap_or_else(|| item.text.clone()),
        };
        let stats = ContentStats::new(&item, &body);
        let json = json::Snapshot::new(item.kind, &body);
        let times = info::CardTimes::new(&item, updated_at);
        Self { details:false,on_edit:None,item, body: body.into(), json, json_expanded: false, code_picker: false, search:None, grid:None, files:None, checking:false, valid_files:false, epoch:0, code_colors: code::PreviewColors::default(), body_scroll: ScrollHandle::new(), json_scroll: UniformListScrollHandle::new(), stats, times, category, images: peekimg::ImageCache::new(clip_store::IMAGE_CACHE_BUDGET), font_size: 14., on_copy: Box::new(on_copy) }
    }

    pub fn json_line_count(&self) -> Option<usize> {
        self.json.as_ref().map(json::Snapshot::line_count)
    }

    /// 保存语言选择。回调本身已经在 Shell 的更新闭包里，必须直接改 `shell`，
    /// 不能再用 `cx.entity().update/read` 二次借用同一个实体（GPUI 会 double lease panic）。
    fn choose_code(
        shell: &mut Shell<Self>,
        choice: Option<clip_store::db::code_marks::CodeChoice>,
        cx: &mut Context<Shell<Self>>,
    ) {
        let id = shell.paper.item.id;
        let body = shell.paper.body.clone();
        let result = clip_store::db::with(|db| {
            let changed = match choice {
                Some(choice) => db.set_code_choice(id, &body, choice)?,
                None => db.reset_code_choice(id, &body)?,
            };
            if changed { db.code_language(id).map(Some) } else { Ok(None) }
        });
        let Some(Ok(Some(language))) = result else {
            super::super::notify::notice(super::super::notify::Class::Error, "preview.code_save_failed", "");
            return;
        };
        clip_store::history::reload_from_disk();
        clip_win::input_wake::post(clip_win::hotkey::line_hwnd());
        if shell.paper.item.code_language != language {
            shell.paper.code_colors.clear();
            shell.paper.item.code_language = language;
        }
        shell.paper.code_picker = false;
        cx.notify();
    }

    fn copy(&mut self, format: CopyFormat, cx: &mut Context<Shell<Self>>) {
        if self.item.kind==Kind::File {
            if self.checking{return}
            self.checking=true;
            self.epoch+=1;
            let epoch=self.epoch;
            cx.notify();
            // 网络盘无响应时允许重试，旧任务晚到不得触发复制。
            cx.spawn(async move |weak,cx|{
                cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
                let _=weak.update(cx,|shell,cx|{
                    let p=&mut shell.paper;
                    if p.checking && p.epoch==epoch {
                        p.epoch+=1;p.checking=false;p.valid_files=false;
                        p.files=Some(vec![None;p.item.files.len()]);cx.notify();
                    }
                });
            }).detach();
            let paths=self.item.files.clone();
            cx.spawn(async move|weak,cx|{
                let checked=cx.background_executor().spawn(async move{
                    paths.iter().map(|p|std::fs::metadata(p).ok().map(|m|m.len())).collect::<Vec<_>>()
                }).await;
                let _=weak.update(cx,|shell,cx|{
                    let p=&mut shell.paper;
                    if p.epoch!=epoch{return}
                    p.checking=false;
                    let valid=checked.iter().all(Option::is_some)&&p.item.pending_files==0&&!checked.is_empty()
                        && clip_store::history::store().lock().unwrap().iter().any(|i|i.id==p.item.id && i.files==p.item.files && !clip_store::item_file_invalid(i));
                    p.valid_files=valid;p.files=Some(checked);
                    if valid&&!matches!(format,CopyFormat::Check){p.copy_checked(format,cx)}
                    cx.notify();
                });
            }).detach();
            return;
        }
        self.copy_checked(format,cx)
    }

    fn copy_checked(&mut self,format:CopyFormat,cx:&mut Context<Shell<Self>>){
        let result = match self.item.kind {
            Kind::File if matches!(format,CopyFormat::File(_)|CopyFormat::Path(_)|CopyFormat::Locate(_))=>match format{
                CopyFormat::File(i)=>clip_win::copy_files(std::slice::from_ref(&self.item.files[i])),
                CopyFormat::Path(i)=>clip_win::copy_text(&self.item.files[i].to_string_lossy()),
                CopyFormat::Locate(i)=>{let path=&self.item.files[i];if self.item.dir_flags.get(i)==Some(&true){let _=clip_win::shell_open::open_path(path);}else{cx.reveal_path(path);}return},
                _=>unreachable!()
            },
            Kind::File if matches!(format, CopyFormat::FirstFile) => self.item.files.first().ok_or_else(|| "文件列表为空".to_owned()).and_then(|path| clip_win::copy_files(std::slice::from_ref(path))),
            Kind::File if self.item.pending_files > 0 => Err("本机缺少文件，无法复制整张卡片".into()),
            Kind::File if self.item.files.is_empty() => Err("文件列表为空".into()),
            Kind::File => clip_win::copy_files(&self.item.files),
            _ => {
                let text = match (format, &self.json) {
                    (CopyFormat::CompactJson, Some(snapshot)) => &snapshot.compact,
                    (CopyFormat::PrettyJson, Some(snapshot)) => &snapshot.pretty,
                    _ => self.body.as_ref(),
                };
                clip_win::copy_text(text)
            }
        };
        match result {
            Ok(()) => {
                super::super::notify::copied(&self.item, None);
                (self.on_copy)(self.item.id, cx);
                if let Some(latest) = clip_store::history::store().lock().unwrap().iter().find(|item| item.id == self.item.id) {
                    self.item.paste_count = latest.paste_count;
                    self.item.last_pasted_at = latest.last_pasted_at;
                }
                cx.notify();
            }
            Err(error) => super::super::notify::notice(super::super::notify::Class::Error, "app.copy_failed", error),
        }
    }
}

impl Paper for PreviewPaper {
    const SPACE_CLOSE: bool = true;
    fn escape(&mut self,cx:&mut Context<Shell<Self>>)->bool {
        if self.code_picker {self.code_picker=false;cx.notify();false}else{true}
    }
    fn closing(&mut self, window: &mut Window, _cx: &mut App) {
        self.epoch+=1;
        self.code_colors.clear();
        self.images.clear();
        self.images.flush_dropped(window);
    }

    fn zoom(&mut self, delta: f32, cx: &mut Context<Shell<Self>>) {
        let next = (self.font_size + delta.signum()).clamp(10., 32.);
        if delta != 0. && self.font_size != next { self.font_size = next; cx.notify(); }
    }

    fn content(&mut self, size: Size<Pixels>, window: &mut Window, cx: &mut Context<Shell<Self>>) -> AnyElement {
        self.images.flush_dropped(window);
        if self.item.kind==Kind::File&&self.files.is_none()&&!self.checking{self.copy(CopyFormat::Check,cx)}
        let search=self.search.get_or_insert_with(||{let search=cx.new(|cx|InputState::new(window,cx));cx.observe(&search,|_,_,cx|cx.notify()).detach();search}).clone();
        let prefs = &app_state::read(cx).settings;
        let lang = i18n::resolve(&prefs.lang);
        let palette = ui_kit::theme::palette_with_accent(ThemeId::from_key(&prefs.theme), &prefs.accent);
        let item = self.item.clone();
        let privacy = clip_store::privacy::policy();
        let masked = privacy.hides(item.sensitive || privacy.matches(&self.body));
        let json = self.json.as_ref().filter(|_| !masked);
        let body: SharedString = if masked { clip_store::privacy::mask(&self.body).into() } else { self.body.clone() };
        let dark = prefs.theme == "graphite";
        let language = item.code_language.as_deref().filter(|_| !masked && json.is_none());
        let view = cx.entity().downgrade();
        self.code_colors.update_language(language, &body, move |spans, cx| {
            let _ = view.update(cx, |shell, cx| {
                shell.paper.code_colors.complete(spans);
                cx.notify();
            });
        }, cx);
        let multi = item.kind == clip_core::model::Kind::File && item.files.len() > 1;
                let multi_images = multi && (item.thumb_path.is_some() || item.image_path.is_some());
                let all_dirs = item.kind == clip_core::model::Kind::File
                    && !item.files.is_empty()
                    && item.dir_count() == item.files.len();
                let type_label = match item.kind {
                    Kind::Text if self.json.is_some() => "JSON",
                    Kind::Text if item.code_language.is_some() => i18n::t(lang, "card.code"),
                    clip_core::model::Kind::Text => ui_kit::i18n::t(lang, "card.text"),
                    clip_core::model::Kind::Link => ui_kit::i18n::t(lang, "rope.menu.link"),
                    clip_core::model::Kind::Color => ui_kit::i18n::t(lang, "card.color"),
                    clip_core::model::Kind::Image => ui_kit::i18n::t(lang, "rope.menu.image"),
                    // 多选图片在库里是文件卡（带首张缩略图），标题按用户看到的东西说。
                    clip_core::model::Kind::File if multi_images => ui_kit::i18n::t(lang, "rope.menu.image"),
                    clip_core::model::Kind::File if all_dirs => ui_kit::i18n::t(lang, "card.folder"),
                    clip_core::model::Kind::File => ui_kit::i18n::t(lang, "rope.menu.file"),
                };
                let content: AnyElement = if masked {
                    div().text_size(px(self.font_size)).text_color(palette.ink).child(body.clone()).into_any_element()
                } else { match item.kind {
                    Kind::Text if self.json.is_none() && item.code_language.is_some() => div()
                        .font_family("Consolas").text_size(px(self.font_size)).text_color(palette.ink)
                        .child(StyledText::new(body.clone()).with_highlights(self.code_colors.styles(dark).iter().cloned()))
                        .into_any_element(),
                    clip_core::model::Kind::Text => div()
                        .text_size(px(self.font_size))
                        .text_color(palette.ink)
                        .child(body.clone())
                        .into_any_element(),
                    clip_core::model::Kind::Link => {
                        let host = link_host(&body);
                        let panel = div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().text_lg().text_color(palette.ink).child(host))
                            .child(
                                div()
                                    .text_size(px(self.font_size))
                                    .text_color(rgb(0x2B6CB0))
                                    .child(body.clone()),
                            );
                        panel.into_any_element()
                    }
                    clip_core::model::Kind::Color => div()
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
                    clip_core::model::Kind::Image => div().into_any_element(),
                    clip_core::model::Kind::File => {
                        let grid=self.grid.unwrap_or(multi_images);
                        if multi_images&&grid&&self.valid_files&&!self.checking {
                            preview_grid(&mut self.images,&item,palette,cx)
                        } else {div().into_any_element()}
                    }
                } };
        let narrow = size.width < px(620.);
        let info = info::render(&item, &self.stats, &self.times, lang, palette, narrow);
        let scroll = match json {
            Some(snapshot) => {
                let list = snapshot.render(self.json_expanded, self.font_size, lang, cx.listener(|this, _, _, cx| {
                    this.paper.json_expanded = !this.paper.json_expanded;
                    cx.notify();
                })).track_scroll(&self.json_scroll)
                    .on_scroll(scroll_body(self.json_scroll.0.borrow().base_handle.clone()));
                preview_viewport(list, &self.json_scroll, palette)
            }
            None if !masked && item.kind==Kind::File && !(multi_images&&self.grid.unwrap_or(true)&&self.valid_files&&!self.checking)=>{
                let grid=self.grid.unwrap_or(multi_images);
                let width=size.width.as_f32()-48.-if self.details&&!narrow{220.}else{0.};
                let cols=if grid{((width/184.) as usize).max(1)}else{1};
                let count=item.files.len();
                let view=cx.entity().downgrade();
                let list=uniform_list("file-rows",count.div_ceil(cols),move|range,_,cx|{
                    view.update(cx,|s,cx|{
                        let p=&s.paper;
                        range.map(|row|preview_rows(&p.item,lang,palette,grid,cols,p.files.as_deref(),p.valid_files&&!p.checking,
                            row*cols..((row+1)*cols).min(count),cx)).collect::<Vec<_>>()
                    }).unwrap_or_default()
                }).size_full().track_scroll(&self.json_scroll);
                preview_viewport(list,&self.json_scroll,palette)
            }
            None => {
                let handle = &self.body_scroll;
                let body = div().id("preview-body").size_full().flex().items_start()
                    .pr(px(10.)).pb(px(10.)).overflow_hidden().track_scroll(handle)
                    .on_scroll(scroll_body(handle.clone()))
                    // 正文按自然宽度布局，窄内容仍铺满纸面。
                    .child(div().flex_none().min_w_full().whitespace_nowrap().child(content));
                preview_viewport(body, handle, palette)
            }
        };
        let main = div().flex_1().min_h(px(0.)).flex().gap(px(12.)).child(scroll).when(self.details||json.is_some()||language.is_some(),|d|d.child(info));
        let main = if narrow { main.flex_col() } else { main };
        let mut source = div().flex_1().min_w(px(0.)).flex().items_center().gap_1();
        if let Some(path) = &item.source_icon {
            source = source.child(div().size(px(14.)).flex_shrink_0().child(img(path.clone()).size_full()));
        }
        let time = timefmt::day_and_time(item.ts);
        let source_text = match item.source.as_deref().filter(|name| !name.is_empty()) {
            Some(name) => format!("{name} · {time}"),
            None => time,
        };
        let source = source.child(div().min_w(px(0.)).truncate().text_color(palette.ink_soft).child(source_text));
        let mut title = div().h(px(34.)).flex_shrink_0().flex().items_center().gap_2()
            .child(div().px(px(8.)).rounded(rs(10.)).bg(ui_kit::theme::with_alpha(palette.accent, 30)).text_color(palette.accent).child(type_label))
            .children(self.category.as_ref().map(|(name, color)| div().px(px(8.)).rounded(rs(10.)).bg(rgb(*color)).text_color(if ((color >> 16 & 255) * 2126 + (color >> 8 & 255) * 7152 + (color & 255) * 722) >= 1_402_500 { rgb(0x2E2A2C) } else { rgb(0xFFFFFF) }).child(name.clone())))
            .children(item.note.as_ref().filter(|body| !body.trim().is_empty()).map(|_| div().child(i18n::t(lang, "rope.card.preview_note"))))
            .child(source);
        let action=|id:&'static str,key:&'static str,label:String,color:Rgba|{
            let size=if id=="preview-copy"{ui_card::glyph::IconSize::Primary}else{ui_card::glyph::IconSize::Toolbar};
            ui_card::glyph::action(size,div().id(id).size(px(30.)).flex().items_center().justify_center().rounded(rs(6.)).cursor_pointer()
                .hover(move|s|if id=="preview-copy"{s.opacity(0.85)}else{s.bg(ui_kit::theme::with_alpha(palette.accent,32))}).active(|s|s.opacity(0.7)),key,label,color)
        };
        let pin = if item.pinned { "rope.card.preview_favorite_on" } else { "rope.card.preview_favorite_off" };
        let zh=lang==i18n::Lang::Zh;
        if json.is_none() && language.is_none(){
            title=title.child(action("details",if self.details{"close"}else{"info"},match (zh,self.details){(true,true)=>"收起",(true,false)=>"详情",(false,true)=>"Hide",_=>"Details"}.into(),palette.ink)
                .on_click(cx.listener(|s,_,_,cx|{s.paper.details=!s.paper.details;cx.notify()})));
        }
        let blocked=item.kind==Kind::File&&(!self.valid_files||self.checking);
        let mut foot = div().flex().items_center().gap_1()
            .child(action("preview-pin","favorite", i18n::t(lang, pin).into(),if item.pinned{palette.accent}else{palette.ink}).on_click(cx.listener(|this, _, _, cx| {
                this.paper.item.pinned = clip_win::toggle_pin(this.paper.item.id);
                clip_win::input_wake::post(clip_win::hotkey::line_hwnd());
                cx.notify();
            })))
            .child(div().flex_1());
        if !masked&&item.kind==Kind::Text&&json.is_none()&&language.is_none()&&self.on_edit.is_some(){
            foot=foot.child(action("edit","edit",(if zh{"编辑"}else{"Edit"}).into(),palette.ink).on_click(cx.listener(|s,_,_,cx|{
                if let Some(edit)=s.paper.on_edit.take(){let id=s.paper.item.id;cx.defer(move|cx|edit(id,cx));}
            })));
        }
        if !masked && item.kind == Kind::Text && json.is_none() {
            let label = match item.code_language.as_deref() {
                None => i18n::t(lang, "preview.mark_as_code").to_string(),
                Some("") => i18n::t(lang, "preview.code_language").to_string(),
                Some(name) => clip_core::code::language_label(name)
                    .map(str::to_owned)
                    .unwrap_or_else(|| name.to_string()),
            };

            title = title.child(action("preview-code-picker","code",label,palette.ink)
                .when(self.code_picker,|d|d.bg(ui_kit::theme::with_alpha(palette.accent,30)))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.paper.code_picker = !this.paper.code_picker;
                    if this.paper.code_picker && let Some(input)=&this.paper.search{ input.read(cx).focus_handle(cx).focus(window,cx); }
                    cx.notify();
                })));
        }
        let main = if !masked && self.code_picker && json.is_none() {
            use clip_store::db::code_marks::CodeChoice;
            let current = clip_store::db::with(|db| db.code_choice(item.id))
                .and_then(Result::ok).flatten();
            let mut options: Vec<(String, String, Option<CodeChoice>, bool)> = vec![
                ("code-auto".into(), i18n::t(lang, "preview.code_auto").into(), None, current.is_none()),
                ("code-text".into(), i18n::t(lang, "preview.code_text").into(), Some(CodeChoice::Text), current == Some(CodeChoice::Text)),
                ("code-unknown".into(), i18n::t(lang, "preview.code_unknown").into(), Some(CodeChoice::Code(None)), current == Some(CodeChoice::Code(None))),
            ];
            let q=search.read(cx).value().trim().to_lowercase();
            for info in clip_core::code::languages() {
                if !info.label.to_lowercase().contains(&q)&&!info.id.to_lowercase().contains(&q){continue}
                options.push((
                    format!("code-lang-{}", info.id),
                    info.label.clone(),
                    Some(CodeChoice::Code(Some(info.id.clone()))),
                    matches!(&current, Some(CodeChoice::Code(Some(id))) if id == &info.id),
                ));
            }
            let mut picker = div().id("preview-code-picker-list").w_full().flex().flex_wrap().gap_1()
                .p_1().max_h(px(176.)).overflow_scroll().flex_shrink_0();
            picker=picker.child(div().w_full().child(ui_kit::widgets::paper_input(&search,palette,window,cx)));
            for (id, label, selection, selected) in options {
                let pill = div().id(ElementId::Name(id.into()))
                    .h(px(24.)).px(px(8.)).flex().items_center()
                    .rounded(rs(12.))
                    .border_1()
                    .border_color(if selected { palette.accent } else { ui_kit::theme::with_alpha(palette.ink_soft, 55) })
                    .bg(if selected { ui_kit::theme::with_alpha(palette.accent, 30) } else { palette.card })
                    .text_size(px(11.5))
                    .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .text_color(if selected { palette.accent } else { palette.ink_soft })
                    .cursor_pointer()
                    .hover(move |s| s.border_color(palette.accent).text_color(palette.ink))
                    .active(|s| s.opacity(0.78))
                    .child(if selected{format!("✓ {label}")}else{label})
                    .on_click(cx.listener(move |shell, _, _, cx| Self::choose_code(shell, selection.clone(), cx)));
                picker = picker.child(pill);
            }
            div().flex_1().min_h(px(0.)).flex().flex_col().gap_1().child(picker).child(main)
        } else { main };
        if item.kind==Kind::File {
            let grid=self.grid.unwrap_or(multi_images);
            title=title.child(format!("× {}",item.files.len())).child(action("recheck","refresh",match(zh,self.checking){(true,true)=>"检查中",(true,false)=>"重新检查路径",(false,true)=>"Checking",_=>"Check paths"}.into(),palette.ink).when(self.checking,|d|d.opacity(0.45))
                .on_click(cx.listener(|s,_,_,cx|s.paper.copy(CopyFormat::Check,cx))));
            if multi {
                let mut tabs=div().flex().rounded(rs(8.)).bg(ui_kit::theme::with_alpha(palette.ink,12)).p(px(2.));
                for (mode,label) in [(false,if zh{"列表"}else{"List"}),(true,if zh{"网格"}else{"Grid"})]{
                    tabs=tabs.child(action(if mode{"grid"}else{"list"},if mode{"grid"}else{"list"},label.into(),if mode==grid{palette.accent}else{palette.ink_soft})
                        .when(grid==mode,|d|d.bg(palette.card).text_color(palette.accent).shadow_sm())
                        .on_click(cx.listener(move|s,_,_,cx|{s.paper.grid=Some(mode);cx.notify()})));
                }
                title=title.child(tabs);
            }
            if all_dirs{foot=foot.child(action("preview-open-first","folder",i18n::t(lang,"card.open_first").into(),palette.ink).on_click(cx.listener(|s,_,_,cx|s.paper.copy(CopyFormat::Locate(0),cx))));}
        }
        if item.kind==Kind::Color && !masked && let Some(c)=parse_hex_color(&body){
            let rgb=format!("rgb({}, {}, {})",(c.r*255.).round() as u8,(c.g*255.).round() as u8,(c.b*255.).round() as u8);
            foot=foot.child(action("rgb","dropper",format!("{} {rgb}",i18n::t(lang,"app.copy")),palette.ink).on_click(move|_,_,_|{let _=clip_win::copy_text(&rgb);}));
        }
        if multi {
            foot = foot.child(action("preview-copy-first","first", i18n::t(lang, "card.copy_first").into(),palette.ink)
                .on_click(cx.listener(|this, _, _, cx| this.paper.copy(CopyFormat::FirstFile, cx))));
        }
        let label = if multi {
            i18n::t(lang, "rope.card.preview_copy_all_count")
                .replace("{label}", i18n::t(lang, "card.copy_all"))
                .replace("{count}", &i18n::count_pill(lang, item.files.len(), "items"))
        } else { i18n::t(lang, "app.copy").into() };
        foot = foot.child(action("preview-copy",if multi{"stack"}else{"copy"},label,rgb(0xffffff)).bg(palette.accent).text_color(rgb(0xFFFFFF))
            .on_click(cx.listener(|this, _, _, cx| this.paper.copy(CopyFormat::Original, cx))));
        if json.is_some() {
            for (id, key, format) in [
                ("preview-copy-compact", "preview.json_copy_compact", CopyFormat::CompactJson),
                ("preview-copy-pretty", "preview.json_copy_pretty", CopyFormat::PrettyJson),
            ] {
                foot = foot.child(action(id,if id=="preview-copy-compact"{"compact"}else{"pretty"},i18n::t(lang,key).into(),palette.ink)
                    .on_click(cx.listener(move |this, _, _, cx| this.paper.copy(format, cx))));
            }
        }
        div().w(size.width).h(size.height).flex().flex_col().gap_2().px(px(16.)).pb(px(16.)).text_xs()
            .child(title).child(main)
            .children(item.note.as_ref().filter(|body| !body.trim().is_empty()).map(|note| {
                let text: String = note.chars().take(90).collect();
                div().flex_shrink_0().px(px(10.)).py(px(6.)).border_1().border_l_3().border_color(rgb(0xE7DFD8))
                    .text_color(palette.ink).child(if note.chars().nth(90).is_some() { format!("{text}…") } else { text })
            })).child(if blocked{div().text_color(palette.ink_soft).child(if self.checking{"…"}else{"⚠  ↻"}).into_any_element()}else{foot.into_any_element()}).into_any_element()
    }
}

fn scroll_body(handle: ScrollHandle) -> impl Fn(&ScrollEvent, &mut Window, &mut App) {
    move |event, window, cx| {
        // Ctrl 滚轮交给纸窗缩放，Shift 滚轮平移长行。
        if event.modifiers.control {
            return;
        }
        let mut delta = event.delta.pixel_delta(window.line_height());
        if event.modifiers.shift && delta.x == px(0.) {
            delta = point(delta.y, px(0.));
        }
        let before = handle.offset();
        let max = handle.max_offset();
        let after = point(
            (before.x + delta.x).clamp(-max.x, px(0.)),
            (before.y + delta.y).clamp(-max.y, px(0.)),
        );
        if before != after {
            handle.set_offset(after);
            window.refresh();
            cx.stop_propagation();
        }
    }
}

fn preview_viewport(body: impl IntoElement, handle: &(impl ScrollbarHandle + Clone), palette: Palette) -> Div {
    div().relative().flex().flex_1().min_w_0().min_h_0()
        .child(body)
        .child(Scrollbar::new(handle).mode(ScrollbarMode::Always).styles(|styles| {
            styles
                .track(|s| s.width(px(10.)).bg(ui_kit::theme::with_alpha(palette.rope, 32).into()))
                .thumb(|s| s.width(px(6.)).inset(px(2.)).radius(rs(3.)).min_length(px(22.)).bg(palette.rope))
                .thumb_hover(|s| s.bg(palette.peg_bottom))
                .thumb_active(|s| s.bg(palette.accent))
        }))
}

fn link_host(text: &str) -> String {
    let trimmed = text.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if host.is_empty() {
        trimmed.to_string()
    } else {
        host.to_string()
    }
}

/// 网格格位宽（稿：190×118，间隙 8）。
const GRID_CELL_W: f32 = 190.0;
/// 网格格位高（缩略图 96 + 名称约 22）。
const GRID_CELL_H: f32 = 118.0;
/// 网格间隙。
const GRID_GAP: f32 = 8.0;
/// 列表行高。
const ROW_H: f32 = 70.0;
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

/// 图片多选：3 列网格（格 190×118，间隙 8），画到 `MAX_GRID` 为止，其余靠正文滚动。
fn preview_grid(
    images: &mut peekimg::ImageCache,
    item: &clip_core::model::ClipItem,
    palette: Palette,
    cx: &mut Context<Shell<PreviewPaper>>,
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
            let data = images.render_get((source.to_path_buf(), GRID_IMG_PX_W, GRID_IMG_PX_H), |shell: &mut Shell<PreviewPaper>| &mut shell.paper.images, cx);
            // 点格子的回调要带着「这张卡的元数据」（来源/时间/粘贴次数），
            // 所以先把卡片 id 记下，点击时再从内存列表里取一份（列表可能已经刷新）。
            let open_path = path.clone();
            let snapshot = item.clone();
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
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let target = PreviewTarget::of_cell(&snapshot, open_path.clone());
                        super::open(target, cx);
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
                            .text_size(px(10.))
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


/// 文件 / 文件夹多选：32 高列表（图标 20×24 + 名称 + 类型 + 所在目录），首屏 6 行。
///
/// 顺序就是 `files` 的顺序（= `item_file.pos`，用户的粘贴顺序），不排序、不分组。
/// 不带大小：库里没有 size 列，逐行 stat 会卡。
fn preview_rows(item:&ClipItem,lang:i18n::Lang,p:Palette,grid:bool,cols:usize,checked:Option<&[Option<u64>]>,ready:bool,range:std::ops::Range<usize>,cx:&Context<Shell<PreviewPaper>>)->AnyElement{
    let vacancies=cols.saturating_sub(range.len());
    let mut list=div().flex().w_full().pr(px(12.)).when(grid,|d|d.gap_2().h(px(186.))).when(!grid,|d|d.flex_col());
    for i in range{let path=&item.files[i];
        let dir=item.dir_flags.get(i)==Some(&true);
        let name=path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        let short=if name.chars().count()>38{format!("{}…{}",name.chars().take(22).collect::<String>(),name.chars().rev().take(13).collect::<String>().chars().rev().collect::<String>())}else{name.into_owned()};
        let meta=match checked.and_then(|v|v.get(i)){None=>"…".to_string(),Some(None)=>"⚠".into(),Some(Some(_)) if dir=>i18n::t(lang,"card.dir_label").into(),Some(Some(n))=>clip_store::maintenance::human_bytes(*n)};
        let mut row=div().flex().items_center().gap_2().p_2().flex_none().rounded(rs(8.)).border_1().border_color(p.rope)
            .when(grid,|d|d.flex_col().flex_1().min_w_0().h(px(178.))).when(!grid,|d|d.h(px(ROW_H)))
            .child(fileicon::card_icon(path,dir))
            .child(div().flex_1().min_w_0().max_w_full().child(div().text_sm().truncate().child(short))
                .child(div().text_xs().truncate().text_color(p.ink_soft).child(path.parent().unwrap_or(path).display().to_string())))
            .child(meta);
        let mut actions=div().flex().gap_1();
        let zh=lang==i18n::Lang::Zh;
        for (glyph,op) in [(if zh{"复制"}else{"Copy"},CopyFormat::File(i)),(if zh{"路径"}else{"Path"},CopyFormat::Path(i)),(if zh{"定位"}else{"Show"},CopyFormat::Locate(i))]{
            actions=actions.child(ui_card::glyph::action(ui_card::glyph::IconSize::Inline,div().id(ElementId::Name(format!("file-{i}-{glyph}").into())).h(px(30.)).px_1().text_xs().rounded(rs(6.)).flex().items_center().justify_center(),match op{CopyFormat::File(_)=>"copy",CopyFormat::Path(_)=>"path",_=>"folder"},glyph,p.ink)
              .when(!ready,|d|d.opacity(0.4)).when(ready,|d|d.focusable().tab_index(0).focus(move|s|s.bg(ui_kit::theme::with_alpha(p.accent,35))).on_key_down(cx.listener(move|s,e:&KeyDownEvent,_,cx|{if matches!(e.keystroke.key.as_str(),"space"|"enter"){cx.stop_propagation();s.paper.copy(op,cx)}})).cursor_pointer().hover(move|s|s.bg(ui_kit::theme::with_alpha(p.accent,28))).active(|s|s.opacity(0.7)).on_click(cx.listener(move|s,_,_,cx|s.paper.copy(op,cx)))));
        }
        row=row.child(actions);list=list.child(row);
    }
    // 虚拟行独立布局，末行补空位以保持同列等宽。
    for _ in 0..vacancies { list=list.child(div().flex_1().min_w_0()); }
    list.into_any_element()
}

#[cfg(test)]
mod tests {
    // 显式导入：use super::* 会把整个 line 模块的类型拖进来，测试宏展开会爆递归上限。
    use super::{grid_rows, PreviewPaper, MAX_GRID};

    #[test]
    fn preview_snapshots_full_text_and_counts_more_than_one_mib() {
        use clip_core::model::{ClipItem, Kind};

        let id = u64::MAX;
        let full = "汉\n".repeat(300_000);
        assert!(full.len() > 1024 * 1024);
        clip_store::history::cache_text(id, &full);
        let item = ClipItem::fresh(id, Kind::Text, "摘要".into(), None, Vec::new(), 0, None, None);
        let preview = PreviewPaper::new(item, None, None, |_, _| {});
        clip_store::history::cache_text(id, "changed after opening");
        assert_eq!(preview.body.as_ref(), full.as_str());
        assert!(matches!(preview.stats, super::ContentStats::Text { chars: 600_000, lines: 300_000 }));
    }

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
