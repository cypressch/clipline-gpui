//! 绳窗编辑入口和稿纸正文。
use crate::*;
use clip_core::model::Kind;
use gpui_kit::{component::input::{Editor, EditorState, }, prelude::FluentBuilder as _};
use ui_overlay::preview::{json, window::{self, Paper, Shell}};
use super::editor_json::{self, Draft};

impl LineView {
    pub(crate) fn begin_edit_full(&mut self, id: u64, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(id, cx);
    }

    pub fn open_editor(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(item) = self.items.iter().find(|item| item.id == id) else { return };
        let kind = item.kind;
        let text = clip_store::history::full_text(id).unwrap_or_else(|| item.text.clone());
        if clip_store::privacy::hides(item.sensitive) || clip_store::privacy::display(&text) != text {
            return;
        }
        let is_json = json::recognize(kind, &text).is_some();
        self.close_paper(cx);
        if self.paper.is_some(){return}
        crate::hooks::preview::close();
        self.pending_copy.remove(&id);
        self.drag_origin = None;
        let rope = cx.entity().downgrade();
        if let Some((handle, view)) = window::open((760., 560.), cx, move |window, cx| {
            let editor = cx.new(|cx| {
                let mut editor = EditorState::new(window, cx).searchable(false).replaceable(false).soft_wrap(true).line_number(true);
                editor.set_value(text.clone(), window, cx);
                editor
            });
            let focus = editor.read(cx).focus_handle(cx);
            let subscription = cx.subscribe_in(&editor, window, |shell: &mut Shell<EditorPaper>, _, event, _window, cx| match event {
                InputEvent::PressEnter { secondary: true, .. } => shell.paper.save(cx),
                InputEvent::Change => {shell.paper.refresh_find(cx);cx.notify()},
                _ => {}
            });
            let json = is_json.then(|| {
                let code = cx.new(|cx| {
                    let mut code = EditorState::new(window, cx).language("json").line_number(true).submit_on_enter(true);
                    code.set_highlighter("json", cx);
                    code.set_value(text.clone(), window, cx);
                    code
                });
                let subscription = cx.subscribe_in(&code, window, |shell: &mut Shell<EditorPaper>, _, event, _window, cx| {
                    if !shell.paper.json_active { return; }
                    match event {
                        InputEvent::Change => shell.paper.schedule_validation(cx),
                        InputEvent::PressEnter { shift: false, .. } => shell.paper.save(cx),
                        _ => {}
                    }
                });
                JsonEditor { code, draft: Draft::new(text.clone().into()), _subscription: subscription }
            });
            let fixture = cfg!(debug_assertions) && std::env::var_os("CLIPLINE_PAPER_DESKTOP").is_some()
                && std::env::var_os("CLIPLINE_PAPER_JSON").is_some_and(|mode| mode == "edit");
            let (focus, json_active) = match (fixture, &json) {
                (true, Some(json)) => {
                    eprintln!("PAPER_JSON_EDITOR=1");
                    (json.code.read(cx).focus_handle(cx), true)
                }
                _ => (focus, false),
            };
            EditorPaper { find:None,generation:0,organize:false,conflict:None,jump:None, pending:None,wrap:true,id, kind, editor, focus, original: text, json, json_active, editor_saved: None, editor_esc_warn: None, rope, _subscription: subscription, font: 15. }
        }) {
            self.paper = Some(super::PaperWindow::new(handle, view, false));
        }
        cx.notify();
    }
}

struct JsonEditor {
    code: Entity<EditorState>,
    draft: Draft,
    _subscription: Subscription,
}

struct Find {
    query:Entity<InputState>,
    replacement:Option<Entity<InputState>>,
    matches:Vec<std::ops::Range<usize>>,
    index:usize,
    busy:bool,
    wrapped:bool,
    _events:Subscription,
}

struct EditorPaper {
    find:Option<Find>,
    generation:u64,
    organize:bool,
    conflict:Option<String>,
    id: u64,
    kind: Kind,
    jump:Option<Entity<InputState>>,
    pending:Option<(usize,String,std::ops::Range<usize>,String)>,
    wrap:bool,
    editor: Entity<EditorState>,
    focus: FocusHandle,
    original: String,
    json: Option<JsonEditor>,
    json_active: bool,
    editor_saved: Option<Instant>,
    editor_esc_warn: Option<Instant>,
    rope: WeakEntity<LineView>,
    _subscription: Subscription,
    font: f32,
}

impl EditorPaper {
    fn active_json(&self) -> Option<&JsonEditor> {
        self.json.as_ref().filter(|_| self.json_active)
    }

    fn value(&self, cx: &App) -> SharedString {
        match self.active_json() {
            Some(json) => json.code.read(cx).value(),
            None => self.editor.read(cx).value(),
        }
    }

    fn switch_tab(&mut self, json_active: bool, window: &mut Window, cx: &mut Context<Shell<Self>>) {
        if self.json_active == json_active || self.json.is_none() { return; }
        let value = self.value(cx);
        self.json_active = json_active;
        let json = self.json.as_mut().unwrap();
        if json_active {
            json.code.update(cx, |code, cx| {
                if code.value() != value { code.set_value(value, window, cx); }
                code.focus_handle(cx).focus(window, cx);
            });
            self.schedule_validation(cx);
        } else {
            json.draft.pending = None;
            self.editor.update(cx, |editor, cx| {
                if editor.value() != value { editor.set_value(value, window, cx); }
                editor.focus_handle(cx).focus(window, cx);
            });
        }
        cx.notify();
    }

    fn schedule_validation(&mut self, cx: &mut Context<Shell<Self>>) {
        let Some(json) = &mut self.json else { return; };
        let text = json.code.read(cx).value();
        // 丢弃上一次计时任务。保存还会比对实际正文，防止旧结果放行新输入。
        if json.draft.checked == text {
            json.draft.pending = None;
        } else {
            let task = cx.spawn(async move |shell, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                let _ = shell.update(cx, |shell, cx| {
                    if let Some(json) = &mut shell.paper.json {
                        if json.code.read(cx).value() != text { return; }
                        json.draft = Draft::new(text);
                        cx.notify();
                    }
                });
            });
            self.json.as_mut().unwrap().draft.pending = Some(task);
        }
        cx.notify();
    }

    fn reformat(&mut self, pretty: bool, window: &mut Window, cx: &mut Context<Shell<Self>>) {
        let Some(json) = self.active_json() else { return; };
        let Ok(value) = &json.draft.result else { return; };
        if json.draft.pending.is_some() || json.draft.checked != json.code.read(cx).value() { return; }
        let formatted = json::serialize(value, pretty);
        json.code.update(cx, |code, cx| code.replace_all(formatted, window, cx));
        self.schedule_validation(cx);
    }

    fn refresh_find(&mut self,cx:&mut Context<Shell<Self>>){
        let Some(find)=&mut self.find else{return};
        self.generation+=1;
        let version=self.generation;
        let query=find.query.read(cx).value();
        find.matches.clear();find.index=0;find.wrapped=false;
        find.busy=!query.is_empty();
        cx.notify();
        if !find.busy{return}
        let body=self.editor.read(cx).value();
        cx.spawn(async move|weak,cx|{
            let hits=cx.background_executor().spawn(async move{
                body.match_indices(query.as_ref()).map(|(i,v)|i..i+v.len()).collect::<Vec<_>>()
            }).await;
            let _=weak.update(cx,|shell,cx|{
                let p=&mut shell.paper;
                // 查询和正文共享代数，关窗、换词或新输入都不能套用旧偏移。
                if version!=p.generation{return}
                if let Some(f)=&mut p.find{
                    f.busy=false;f.matches=hits;
                    if let Some(hit)=f.matches.first(){p.editor.update(cx,|e,cx|e.set_selected_range(hit.clone(),cx));}
                    cx.notify();
                }
            });
        }).detach();
    }

    fn find_action(&mut self,id:usize,w:&mut Window,cx:&mut Context<Shell<Self>>){
        if id==17{self.find=None;self.editor.read(cx).focus_handle(cx).focus(w,cx);cx.notify();return}
        let Some(f)=&mut self.find else{return};
        let n=f.matches.len();
        if n==0{return}
        if id==9||id==10{
            f.wrapped=if id==9{f.index+1==n}else{f.index==0};
            f.index=if id==9{(f.index+1)%n}else{(f.index+n-1)%n};
            self.editor.update(cx,|e,cx|e.set_selected_range(f.matches[f.index].clone(),cx));
        }else if let Some(field)=&f.replacement{
            let text=self.editor.read(cx).value();
            let q=f.query.read(cx).value();
            let v=field.read(cx).value();
            let r=f.matches[f.index].clone();
            if text.get(r.clone())!=Some(q.as_ref()){return}
            if id==16{
                self.pending=Some((id,text.to_string(),0..text.len(),text.replace(q.as_ref(),v.as_ref())));
            }else{
                self.editor.update(cx,|e,cx|{e.set_selected_range(r,cx);e.replace(v.to_string(),w,cx);});
            }
        }
        cx.notify();
    }

    fn command(&mut self,cmd:usize,window:&mut Window,cx:&mut Context<Shell<Self>>){
        if matches!(cmd,9|10|15..=17){self.find_action(cmd,window,cx);return}
        if cmd==0||cmd==1{
            let ed=self.editor.read(cx);
            let selected=ed.value()[ed.selected_range()].to_owned();
            let query=cx.new(|cx|{let mut i=InputState::new(window,cx);i.set_value(selected,window,cx);i});
            let replacement=(cmd==1).then(||cx.new(|cx|InputState::new(window,cx)));
            let events=cx.subscribe(&query,|s,_,event:&InputEvent,cx|if matches!(event,InputEvent::Change){s.paper.refresh_find(cx)});
            query.read(cx).focus_handle(cx).focus(window,cx);
            self.find=Some(Find{query,replacement,matches:vec![],busy:false,index:0,wrapped:false,_events:events});
            self.refresh_find(cx);return
        }
        if cmd==14{self.organize=!self.organize;cx.notify();return}
        self.organize=false;
        if cmd==12||cmd==13{
            self.editor.read(cx).focus_handle(cx).focus(window,cx);
            if cmd==12{window.dispatch_action(Box::new(gpui_kit::component::input::Undo),cx)}
            else{window.dispatch_action(Box::new(gpui_kit::component::input::Redo),cx)}
            return
        }
        if cmd==11 {
            let field=cx.new(|cx|InputState::new(window,cx));
            field.read(cx).focus_handle(cx).focus(window,cx);
            self.jump=Some(field);cx.notify();return
        }
        if cmd==2{self.wrap=!self.wrap;}
        self.editor.update(cx,|ed,cx|{
            if ed.is_composing(){return}
            let value=ed.value();let sel=ed.selected_range();
            match cmd{
                2=>ed.set_soft_wrap(self.wrap,window,cx),
                _=>if let Some((range,replacement))=transform(&value,sel,cmd){
                    if cmd>=6 {
                        self.pending=Some((cmd,value.to_string(),range,replacement));
                        return
                    }
                    ed.set_selected_range(range,cx);
                    ed.replace(replacement,window,cx);
                }
            }
        });
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Shell<Self>>) {
        let text = self.value(cx);
        let json = self.active_json().map(|json| &json.draft);
        let Some(updated) = editor_json::save_checked(&text, &self.original, json, EDIT_LIMIT, |text| clip_win::update_text_checked(self.id,text,Some(&self.original))) else { return; };
        let Some(updated) = updated else {
            if let Some(current)=clip_store::db::with(|db|db.text_of(self.id)).flatten()
                && current!=self.original && clip_store::privacy::display(&current)==current {
                self.conflict=Some(current);
                cx.notify();
                return;
            }
            crate::hooks::notify::notice(crate::hooks::notify::Class::Error, "app.save_failed", "");
            return;
        };
        let id = self.id;
        let _ = self.rope.update(cx, move |view, cx| {
            if let Some(card) = view.items.iter_mut().find(|card| card.id == id) {
                card.text = updated.text;
                card.content_hash = updated.content_hash;
            }
            if !view.search.read(cx).value().trim().is_empty() { view.refresh_search(cx); }
            view.start_single_jolt(id, cx);
            cx.notify();
        });
        self.original = text.to_string();
        self.editor_esc_warn=None;
        let at = Instant::now();
        self.editor_saved = Some(at);
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(600)).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.paper.editor_saved == Some(at) { shell.paper.editor_saved = None; cx.notify(); }
            });
        }).detach();
        cx.notify();
    }
}

impl Paper for EditorPaper {
    fn surface_color(&self, _cx: &App) -> Rgba { rgb(0xFFFFFF) }

    fn focus(&self) -> Option<FocusHandle> { Some(self.focus.clone()) }

    fn escape(&mut self, cx: &mut Context<Shell<Self>>) -> bool {
        if self.organize{self.organize=false;cx.notify();return false}
        if self.conflict.take().is_some() || self.jump.take().is_some() || self.pending.take().is_some(){cx.notify();return false}
        if self.find.take().is_some(){cx.notify();return false}
        if self.value(cx).as_ref()==self.original{return true}
        self.editor_esc_warn=Some(Instant::now());
        cx.notify();false
    }

    fn zoom(&mut self, delta: f32, cx: &mut Context<Shell<Self>>) {
        if delta != 0. { self.font = (self.font + delta.signum()).clamp(10., 32.); cx.notify(); }
    }

    fn content(&mut self, size: Size<Pixels>, window: &mut Window, cx: &mut Context<Shell<Self>>) -> AnyElement {
        let prefs = &app_state::read(cx).settings;
        let lang = ui_kit::i18n::resolve(&prefs.lang);
        let palette = ui_kit::theme::palette_with_accent(ThemeId::from_key(&prefs.theme), &prefs.accent);
        // 正文状态：字数、超限、是否有改动；横格间距取实测行高（首帧布局前回落到 22）。
        let value = self.value(cx);
        let count = value.chars().count();
        let over = count.saturating_sub(EDIT_LIMIT);
        let dirty = value.as_ref() != self.original;
        let line_height = self.editor.read(cx).line_height().unwrap_or_else(|| px(22.));
        let step = line_height.as_f32().max(1.0);

        let type_label = match self.kind {
            clip_core::model::Kind::Text => ui_kit::i18n::t(lang, "card.text"),
            clip_core::model::Kind::Link => ui_kit::i18n::t(lang, "rope.menu.link"),
            clip_core::model::Kind::Color => ui_kit::i18n::t(lang, "card.color"),
            clip_core::model::Kind::Image => ui_kit::i18n::t(lang, "rope.menu.image"),
            clip_core::model::Kind::File => ui_kit::i18n::t(lang, "rope.menu.file"),
        };
        // 字数：超限时变红并带「超出 N」；默认灰。
        let count_text = if over == 0 {
            format!("{count} {}", ui_kit::i18n::t(lang, "note.chars"))
        } else {
            format!(
                "{count} {} · {} {over}",
                ui_kit::i18n::t(lang, "note.chars"),
                ui_kit::i18n::t(lang, "note.over_by")
            )
        };
        let count_color = if over == 0 { rgb(0xA79E99) } else { rgb(0xC0352B) };

        // 左下角状态：有 Esc 二次确认提示优先，其次「未保存」。
        let status: Option<&'static str> = if self.editor_esc_warn.is_some() {
            Some(ui_kit::i18n::t(lang, "note.unsaved"))
        } else if dirty {
            Some(ui_kit::i18n::t(lang, "note.unsaved"))
        } else {
            None
        };

        // 白纸底由共用外壳绘制，正文保持透明，避免直角底色盖住外壳圆角。
        let mut paper = div().relative().w(size.width).h(size.height)
            .capture_key_down(cx.listener(|this,event:&KeyDownEvent,w,cx|{
                let p=&mut this.paper;
                if p.json_active||p.pending.is_some()||p.editor_esc_warn.is_some()||p.conflict.is_some(){return}
                let m=event.keystroke.modifiers;
                if let Some(f)=&p.find && (f.query.read(cx).focus_handle(cx).is_focused(w)||f.replacement.as_ref().is_some_and(|v|v.read(cx).focus_handle(cx).is_focused(w))){
                    if f.query.read(cx).is_composing()||f.replacement.as_ref().is_some_and(|v|v.read(cx).is_composing()){return}
                    let id=match event.keystroke.key.as_str(){"enter"|"f3"=>if m.shift{10}else{9},"escape"=>17,_=>return};
                    cx.stop_propagation();p.find_action(id,w,cx);
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.to_lowercase();
                let m=event.keystroke.modifiers;
                if this.paper.conflict.is_some() || this.paper.pending.is_some() || this.paper.editor_esc_warn.is_some(){return}
                if let Some(field)=&this.paper.jump && key=="enter" {
                    if field.read(cx).is_composing(){return}
                    cx.stop_propagation();
                    if let Ok(line)=field.read(cx).value().trim().parse::<usize>() {
                        let value=this.paper.editor.read(cx).value();
                        let offset=if line<=1{0}else{value.match_indices('\n').nth(line-2).map_or(value.len(),|(i,_)|i+1)};
                        this.paper.editor.update(cx,|ed,cx|{ed.set_selected_range(offset..offset,cx);ed.focus_handle(cx).focus(window,cx);});
                        this.paper.jump=None;cx.notify();
                    }
                    return
                }
                if this.paper.jump.is_some(){return}
                if let Some(f)=&this.paper.find && (f.query.read(cx).focus_handle(cx).is_focused(window)||f.replacement.as_ref().is_some_and(|v|v.read(cx).focus_handle(cx).is_focused(window))){return}
                if !this.paper.json_active && this.paper.editor.read(cx).is_composing(){return}
                if !this.paper.json_active && (m.control && matches!(key.as_str(),"d"|"f"|"h"|"g") || m.alt&&matches!(key.as_str(),"up"|"down") || key=="f3"){
                    cx.stop_propagation();
                    this.paper.command(match key.as_str(){"g"=>11,"d"=>3,"f"=>0,"h"=>1,"up"=>4,"down"=>5,_ if m.shift=>10,_=>9},window,cx);
                } else if event.keystroke.modifiers.control && matches!(key.as_str(),"s"|"enter") {
                    cx.stop_propagation();
                    this.paper.save(cx);
                    if !this.paper.json_active && this.paper.editor_saved.is_some() && this.paper.value(cx).as_ref()==this.paper.original { this.close(window,cx); }
                } else if key == "enter" && this.paper.json_active
                    && !event.keystroke.modifiers.shift && !event.keystroke.modifiers.control
                {
                    cx.stop_propagation();
                    this.paper.save(cx);
                }
                let _ = window;
            }));
        if !self.json_active {
            let mut tools=div().id("edit-tools").overflow_x_scroll().absolute().top(px(40.)).left(px(20.)).right(px(20.)).flex().gap_1().items_center();
            let zh=lang==ui_kit::i18n::Lang::Zh;
            let items:&[(usize,&str,&str)]=if self.organize{
                &[(14,"‹ 返回","Back"),(6,"清除行尾空格","Trim line ends"),(7,"去空行","Remove blanks"),(8,"逐行去重","Deduplicate")]
            }else{
                &[(12,"撤销","Undo"),(13,"重做","Redo"),(0,"查找","Find"),(1,"替换","Replace"),(2,"自动换行","Wrap"),(11,"跳行","Go to"),(14,"整理 ▾","Tools ▾")]
            };
            for &(i,cn,en) in items{
                let label=if zh{cn}else{en};
                let key=match i{0=>"search",1=>"replace",2=>"wrap",6=>"trim",7=>"blank",8=>"unique",11=>"jump",12=>"undo",13=>"redo",_ if self.organize=>"back",_=>"tidy"};
                tools=tools.child(ui_card::glyph::action(ui_card::glyph::IconSize::Primary,div().id(("editor-tool",i)).h(px(30.)).px(px(8.)).rounded(rs(6.)).flex().items_center().cursor_pointer()
                  .bg(if i==2&&self.wrap{ui_kit::theme::with_alpha(palette.accent,25)}else{palette.card}).text_size(px(13.)).text_color(palette.ink)
                  .hover(move|s|s.bg(ui_kit::theme::with_alpha(palette.ink,20))).active(|s|s.opacity(0.7)),key,label,if i==2&&self.wrap{palette.accent}else{palette.ink})
                  .on_click(cx.listener(move|s,_,window,cx|s.paper.command(i,window,cx))));
            }
            if let Some(field)=&self.jump{tools=div().id("edit-jump").absolute().top(px(40.)).left(px(20.)).right(px(20.)).flex().items_center().child(if zh{"跳到行"}else{"Line"}).child(ui_kit::widgets::paper_input(field,palette,window,cx));}
            paper=paper.child(tools);
        }
        let paper_width = size.width.as_f32();
        let mut body_top = if self.json_active {42.}else{78.};
        if !self.json_active && let Some(f)=&self.find{
            let zh=lang==ui_kit::i18n::Lang::Zh;
            let n=f.matches.len();
            let status=if f.busy{"…".to_owned()}else{format!("{}{} / {n}",if f.wrapped{"↻ "}else{""},if n>0{f.index+1}else{0})};
            let mut bar=div().absolute().left(px(20.)).right(px(20.)).top(px(body_top)).flex().items_center().gap_1()
                .child(div().flex_1().min_w_0().child(ui_kit::widgets::paper_input(&f.query,palette,window,cx))).child(status);
            if let Some(r)=&f.replacement{bar=bar.child(div().flex_1().min_w_0().child(ui_kit::widgets::paper_input(r,palette,window,cx)));}
            for (id,cn,en) in [(10,"上一处","Previous match"),(9,"下一处","Next match"),(15,"替换","Replace"),(16,"全部替换","Replace all"),(17,"关闭","Close")]{
                if f.replacement.is_none()&&matches!(id,15|16){continue}
                let enabled=id==17||n>0;
                bar=bar.child(ui_card::glyph::action(ui_card::glyph::IconSize::Compact,div().id(("find-action",id)).h(px(30.)).flex().items_center().px_1().text_xs().rounded(rs(6.))
                    .when(!enabled,|d|d.opacity(0.4)).when(enabled,|d|d.cursor_pointer().hover(move|s|s.bg(ui_kit::theme::with_alpha(palette.accent,22)))
                    .on_click(cx.listener(move|s,_,w,cx|s.paper.find_action(id,w,cx)))),match id{10=>"prev",9=>"next",15=>"replace",16=>"all",_=>"close"},if zh{cn}else{en},palette.ink));
            }
            paper=paper.child(bar);body_top+=40.;
        }
        let body_height = (size.height.as_f32() - body_top - 60.).max(0.);

        // ── 头部 h24：类型胶囊 + 字数 ──
        let head = div()
            .absolute()
            .left(px(20.))
            .right(px(20.))
            .top(px(0.))
            .h(px(36.))
            .flex()
            .items_center()
            .child(
                div()
                    .h(px(20.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .bg(ui_kit::theme::with_alpha(palette.accent, 30))
                    .rounded(rs(10.))
                    .text_size(px(11.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.accent)
                    .child(type_label),
            )
            .children(self.json.as_ref().map(|_| {
                div().flex().ml(px(8.)).gap_1().items_center().children([
                    (false, "edit-tab-text", ui_kit::i18n::t(lang, "card.text")),
                    (true, "edit-tab-json", "JSON"),
                ].into_iter().map(|(active, id, label)| {
                    let selected = self.json_active == active;
                    div().id(id).px_2().h(px(24.)).flex().items_center().rounded(rs(6.)).text_xs()
                        .text_color(if selected { palette.accent } else { palette.ink_soft })
                        .when(selected, |div| div.bg(ui_kit::theme::with_alpha(palette.accent, 24)))
                        .cursor_pointer().hover(|s| s.opacity(0.78)).child(label)
                        .on_click(cx.listener(move |this, _, window, cx| this.paper.switch_tab(active, window, cx)))
                }))
            }))
            .child(
                div()
                    .ml_auto()
                    .text_size(px(11.))
                    .text_color(count_color)
                    .child(count_text),
            )
            // 头部下沿的缝边虚线（左右各缩 12）。
            .child(
                div()
                    .absolute()
                    .left(px(-8.))
                    .right(px(-8.))
                    .top(px(36.))
                    .child(dashed_line(paper_width - 24.0, rgb(0xEDE8E4))),
            );


        // ── 正文：横格（间距 = 实测行高）+ 红边线 + Textarea + 底部渐隐 ──
        let rows = (body_height / step).ceil() as usize;
        let mut rules = div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .top(px(0.))
            .h(px(body_height));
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
            .top(px(body_top))
            .h(px(body_height))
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
                    .bg(ui_kit::theme::with_alpha(palette.accent, 66)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.))
                    .right(px(0.))
                    .top(px(0.))
                    .bottom(px(0.))
                    .child(
                        Editor::new(&self.editor)
                            .appearance(false)
                            .bordered(false)
                            .text_size(px(self.font))
                            .line_height(rems(1.375 * self.font / 13.))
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
        if let Some(json) = self.active_json() {
            paper = paper.child(div().id("edit-json-editor").absolute().left(px(20.)).right(px(20.)).top(px(body_top))
                .h(px(body_height)).overflow_hidden().bg(rgb(0xFFFDFB))
                .child(Editor::new(&json.code).appearance(false).bordered(false)
                    .text_size(px(self.font)).text_color(palette.ink).w_full().h(relative(1.))));
        } else {
            paper = paper.child(body);
        }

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
                    .child(dashed_line(paper_width - 24.0, rgb(0xEDE8E4))),
            );
        if let Some(json) = self.active_json() {
            let (label, color) = json.draft.status(&value, lang);
            let (label, color) = if self.editor_esc_warn.is_some() {
                (ui_kit::i18n::t(lang, "note.unsaved").into(), 0xA79E99)
            } else { (label, color) };
            foot = foot.child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis()
                .text_xs().text_color(rgb(color)).child(label));
        } else if let Some(text) = status {
            foot = foot
                .child(
                    div()
                        .w(px(6.))
                        .h(px(6.))
                        .mr(px(6.))
                        .bg(palette.accent)
                        .rounded(rs(3.)),
                )
                .child(div().text_size(px(10.5)).text_color(rgb(0xA79E99)).child(text));
        }
        // 取消：ghost 胶囊。
        let cancel = div()
            .id(ElementId::Name("edit-cancel".into()))
            .h(px(30.))
            .px(px(6.))
            .flex()
            .items_center()
            .rounded(rs(8.))
            .text_size(px(13.))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(rgb(0x6F666B))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0xF4F1EF)))
            .child(ui_card::glyph::draw(ui_card::glyph::IconSize::Inline,"close",palette.ink_soft)).tooltip(move|_,cx|cx.new(|_|ui_card::cards::Hint(ui_kit::i18n::t(lang,"settings.window.cancel").into())).into())
            .on_click(cx.listener(|this, _, window, cx| this.escape(window, cx)));
        // 保存：三态——已保存（600ms）→ 有改动可点 → 无改动/超限置灰。
        let saved_flash = self.editor_saved.is_some();
        let save_enabled = editor_json::can_save(&value, &self.original, self.active_json().map(|json| &json.draft), EDIT_LIMIT);
        let mut save = div()
            .id(ElementId::Name("edit-save".into()))
            .h(px(24.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(rs(8.))
            .text_size(px(12.));
        if saved_flash {
            save = save
                .bg(ui_kit::theme::with_alpha(palette.accent, 31))
                .text_color(palette.accent)
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(ui_kit::i18n::t(lang, "note.saved_ok"));
        } else if save_enabled {
            save = save
                .bg(palette.accent)
                .text_color(rgb(0xFFFFFF))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(|s|s.opacity(0.88)).active(|s|s.opacity(0.7))
                .child(ui_kit::i18n::t(lang, "settings.window.save"))
                .on_click(cx.listener(|this, _, _, cx| this.paper.save(cx)));
        } else {
            save = save
                .bg(rgb(0xF4F1EF))
                .text_color(rgb(0xA79E99))
                .child(ui_kit::i18n::t(lang, "settings.window.save"));
        }
        if !self.json_active {
            let ed=self.editor.read(cx);let range=ed.selected_range();
            let prefix=&value[..ed.cursor()];
            let line=prefix.bytes().filter(|b|*b==10).count()+1;
            let col=prefix.rsplit('\n').next().unwrap_or("").chars().count()+1;
            foot=foot.child(div().text_xs().ml_2().child(if lang==ui_kit::i18n::Lang::Zh{format!("第 {line} 行  第 {col} 列  ·  已选 {} 字符",value[range].chars().count())}else{format!("Line {line}  Column {col}  ·  {} selected",value[range].chars().count())}));
        }
        foot = foot.child(div().flex_1());
        if let Some(json) = self.active_json() {
            let enabled = json.draft.pending.is_none() && json.draft.checked == value && json.draft.result.is_ok();
            for (pretty, id, label) in [(true, "edit-json-format", "preview.json_format"), (false, "edit-json-compact", "preview.json_compact")] {
                let mut button = div().id(id).flex_shrink_0().h(px(30.)).px_2().flex().items_center().rounded(rs(6.))
                    .text_xs().text_color(if enabled { palette.ink_soft } else { rgb(0xA79E99) })
                    .child(ui_kit::i18n::t(lang, label));
                if enabled {
                    button = button.cursor_pointer().hover(|s| s.bg(rgb(0xF4F1EF)))
                        .on_click(cx.listener(move |this, _, window, cx| this.paper.reformat(pretty, window, cx)));
                }
                foot = foot.child(button);
            }
        }
        paper=paper.child(head.child(cancel).child(save));
        paper = paper.child(foot);
        if self.editor_esc_warn.is_some() || self.pending.is_some() {
            let zh=lang==ui_kit::i18n::Lang::Zh;
            let batch=self.pending.is_some();
            let label=if let Some((_,src,r,to))=&self.pending{
                format!("{}  {} → {}",if zh{"替换字符"}else{"Replace characters"},src[r.clone()].chars().count(),to.chars().count())
            }else{ui_kit::i18n::t(lang,"note.unsaved").to_owned()};
            let mut bar=div().absolute().inset_0().occlude().bg(ui_kit::theme::with_alpha(palette.card,244)).flex().flex_col().items_center().justify_center().gap_3().child(label);
            for (idx,name) in (if zh{["继续编辑","放弃","保存"]}else{["Continue","Discard","Save"]}).into_iter().enumerate(){
                if batch && idx==1{continue}
                bar=bar.child(div().id(("guard",idx)).h(px(34.)).px_4().rounded(rs(8.)).flex().items_center().bg(if idx==2{palette.accent}else{palette.card}).text_color(if idx==2{rgb(0xffffff)}else{palette.ink}).cursor_pointer().hover(|s|s.opacity(0.8)).child(if batch&&idx==2{if zh{"应用"}else{"Apply"}}else{name})
                .on_click(cx.listener(move|s,_,w,cx|{
                    s.paper.editor_esc_warn=None;
                    if let Some((_,src,r,to))=s.paper.pending.take(){
                        if idx==2 && s.paper.value(cx).as_ref()==src {s.paper.editor.update(cx,|ed,cx|{ed.set_selected_range(r,cx);ed.replace(to,w,cx);});}
                    }else if idx==1{s.close(w,cx);return}
                    else if idx==2{s.paper.save(cx);if s.paper.value(cx).as_ref()==s.paper.original{s.close(w,cx);return}}
                    cx.notify();
                })));
            }
            paper=paper.child(bar);
        }

        if let Some(current)=&self.conflict{
            let zh=lang==ui_kit::i18n::Lang::Zh;
            let mut compare=div().absolute().inset_0().occlude().bg(palette.card).p_4().flex().flex_col().gap_3()
                .child(if zh{"正文已在其他位置修改"}else{"Content changed externally"});
            for (i,(title,body)) in [(if zh{"当前正文"}else{"Current"},current.as_str()),(if zh{"编辑草稿"}else{"Draft"},value.as_ref())].into_iter().enumerate(){
                compare=compare.child(title).child(div().id(("comparison",i)).flex_1().min_h_0().overflow_y_scroll().child(body.to_owned()));
            }
            let mut actions=div().flex().gap_3();
            for (i,label) in (if zh{["继续编辑","以草稿覆盖当前正文"]}else{["Continue","Replace current with draft"]}).into_iter().enumerate(){
                actions=actions.child(div().id(("external",i)).cursor_pointer().rounded(rs(8.)).px_3().py_2().border_1().border_color(palette.accent)
                    .hover(|s|s.opacity(0.8)).child(label).on_click(cx.listener(move|s,_,_,cx|{
                        if let Some(current)=s.paper.conflict.take() && i==1{
                            let original=std::mem::replace(&mut s.paper.original,current);
                            s.paper.save(cx);
                            if s.paper.value(cx).as_ref()!=s.paper.original{s.paper.original=original;}
                        }
                        cx.notify();
                    })));
            }
            paper=paper.child(compare.child(actions));
        }
        paper.into_any_element()
    }
}

/// 编辑内容的字数上限（超过就不允许保存，只改字色不铺红底）。
const EDIT_LIMIT: usize = 20_000;

/// 一条 4-4 虚线：GPUI 没有 dashed 边框，用 4px 小段拼（宽 616 就是 77 段）。
fn dashed_line(width: f32, color: Rgba) -> AnyElement {
    let mut row = div().h(px(1.)).w(px(width)).flex().gap(px(4.));
    for _ in 0..(width / 8.0).floor().max(0.0) as usize {
        row = row.child(div().w(px(4.)).h(px(1.)).bg(color));
    }
    row.into_any_element()
}

fn transform(text:&str,sel:std::ops::Range<usize>,cmd:usize)->Option<(std::ops::Range<usize>,String)>{
    let nl=if text.contains("\r\n"){"\r\n"}else{"\n"};
    if cmd>=6{
        let range=if sel.is_empty(){0..text.len()}else{sel};
        let src=&text[range.clone()];
        let mut seen=HashSet::new();
        let mut out=src.lines().filter_map(|line|match cmd{
            6=>Some(line.trim_end()),7=> (!line.trim().is_empty()).then_some(line),
            _=>seen.insert(line).then_some(line)
        }).collect::<Vec<_>>().join(nl);
        if src.ends_with('\n')&&!out.is_empty(){out.push_str(nl);}
        return (src!=out).then_some((range,out))
    }
    let start=text[..sel.start].rfind('\n').map_or(0,|i|i+1);
    let end=if !sel.is_empty()&&text[..sel.end].ends_with('\n'){sel.end-1}else{text[sel.end..].find('\n').map_or(text.len(),|i|i+sel.end)};
    let end=end-usize::from(text[..end].ends_with('\r'));
    let block=&text[start..end];
    match cmd{
        3=>Some((end..end,format!("{nl}{block}"))),
        4 if start>0=>{
            let prev=start-1;
            let a=text[..prev].rfind('\n').map_or(0,|i|i+1);
            Some((a..end,format!("{block}{nl}{}",text[a..prev].trim_end_matches('\r'))))
        }
        5 if end<text.len()=>{
            let next=end+text[end..].find('\n')?+1;
            let b=text[next..].find('\n').map_or(text.len(),|i|i+next);
            let b=b-usize::from(text[..b].ends_with('\r'));
            Some((start..b,format!("{}{nl}{block}",&text[next..b])))
        }
        _=>None
    }
}
#[cfg(test)]
mod workbench_tests{
    use super::transform;
    #[test]fn unicode_block_and_crlf(){
        let s="甲\r\n🐟\r\n乙\r\n";
        let (r,v)=transform(s,5..11,4).unwrap();
        let mut t=s.to_owned();t.replace_range(r,&v);
        assert_eq!(t,"🐟\r\n甲\r\n乙\r\n");
        assert_eq!(transform("a\r\na\r\nb\r\n",0..0,8).unwrap().1,"a\r\nb\r\n");
    }
}
