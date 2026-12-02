use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App as GuiApp, Bounds, Context, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, SharedString, WeakEntity, Window, div, px,
};

use super::App;

// 在组件默认间距上微调图标与文字的距离。
pub(super) const MENU_ICON_EXTRA_GAP: Pixels = px(3.);

// PopupMenu 固定用 text_sm（0.875 rem），为文件菜单指定能得到 15 像素字号的基准。
const FILE_MENU_REM_SIZE: Pixels = px(15. / 0.875);

pub(super) fn file_menu_trigger(
    build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> impl IntoElement {
    FileMenuTrigger(
        div()
            .absolute()
            .inset_0()
            .context_menu(build)
            .into_any_element(),
    )
}

struct FileMenuTrigger(AnyElement);

impl IntoElement for FileMenuTrigger {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for FileMenuTrigger {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut GuiApp,
    ) -> (LayoutId, ()) {
        (self.0.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut GuiApp,
    ) {
        window.with_rem_size(Some(FILE_MENU_REM_SIZE), |window| {
            self.0.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut GuiApp,
    ) {
        self.0.paint(window, cx);
    }
}

pub(super) fn app_menu_item(
    owner: &WeakEntity<App>,
    label: impl Into<SharedString>,
    icon: impl Into<Option<IconName>>,
    action: impl Fn(&mut App, &mut Window, &mut Context<App>) + 'static,
) -> PopupMenuItem {
    let mut item = PopupMenuItem::new(label);
    if let Some(icon) = icon.into() {
        item = item.icon(Icon::new(icon).mr(MENU_ICON_EXTRA_GAP));
    }
    with_app_menu_action(owner, item, action)
}

pub(super) fn with_app_menu_action(
    owner: &WeakEntity<App>,
    item: PopupMenuItem,
    action: impl Fn(&mut App, &mut Window, &mut Context<App>) + 'static,
) -> PopupMenuItem {
    let owner = owner.clone();
    let action = std::rc::Rc::new(action);
    item.on_click(move |_, window, cx| {
        let owner = owner.clone();
        let action = action.clone();
        // 菜单关闭并归还焦点后，再执行可能打开窗口或编辑框的动作。
        window.defer(cx, move |window, cx| {
            let _ = owner.update(cx, |app, cx| action(app, window, cx));
        });
    })
}
