//! actionbar.ts keyboard navigation: each bar's items take the focus one at a time, the arrows of the bar's
//! orientation, Home and End move it, Enter and Space press the focused item, and showHover shows its hover.
//! A bar is one tab stop (roving tabindex): the item it last focused, else its first.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{App, BorderStyle, Bounds, Context, Div, FocusHandle, InteractiveElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Stateful, Styled, IntoElement, Window, canvas, fill, outline, px};

use super::Workbench;

#[derive(Default)]
pub(super) struct ActionBars {
    pub(super) handles: RefCell<HashMap<(&'static str, String), FocusHandle>>,
    /// Each bar's items in the last frame's order, with their bounds.
    drawn: Rc<RefCell<HashMap<&'static str, Vec<DrawnItem>>>>,
    /// Each bar's items from the last frame that drew any, for the roving tab stop of a bar cleared before its items.
    previous: RefCell<HashMap<&'static str, Vec<DrawnItem>>>,
    /// actionbar.ts `focusedItem`: the item the bar gives the focus back to.
    last: HashMap<&'static str, FocusHandle>,
    /// The names of an editor window's own bars, by the main window's name and the window's part.
    part_bars: RefCell<HashMap<(&'static str, u32), &'static str>>,
}

struct DrawnItem {
    focus: FocusHandle,
    bounds: Bounds<Pixels>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ActivityBarKeyAction {
    FocusActivityBar,
    FocusGlobalActivityBar,
    FocusLastActivityItem,
    ToggleCompactMenu,
}

/// `activitybarPart.ts` `installMenubar` (`menuBarContainer` keydown), `registerKeyboardNavigationListeners`
/// (`compositeBarContainer` and `globalCompositeBar.element` keydown), with `ActionBar` (`preventLoopNavigation: true`)
/// first taking the Up/Down keys that have a neighbor in the bar. `None` leaves the key to the bar's own items.
fn activity_bar_key_action(bar: &str, key: &str, current: usize, last: usize) -> Option<ActivityBarKeyAction> {
    match bar {
        "activity-menubar" => match key {
            "down" | "right" => Some(ActivityBarKeyAction::FocusActivityBar),
            _ => None,
        },
        "activity" => match key {
            "down" if current == last => Some(ActivityBarKeyAction::FocusGlobalActivityBar),
            "right" => Some(ActivityBarKeyAction::FocusGlobalActivityBar),
            "up" if current == 0 => Some(ActivityBarKeyAction::ToggleCompactMenu),
            "left" => Some(ActivityBarKeyAction::ToggleCompactMenu),
            _ => None,
        },
        "global-activity" => match key {
            "up" if current == 0 => Some(ActivityBarKeyAction::FocusLastActivityItem),
            "left" => Some(ActivityBarKeyAction::FocusLastActivityItem),
            _ => None,
        },
        _ => None,
    }
}

impl Workbench {
    /// The bar's container with its key handler; rendering it forgets the items the last frame drew.
    pub(super) fn action_bar(&self, bar: &'static str, vertical: bool, container: Div, cx: &mut Context<Self>) -> Div {
        self.forget_action_bar_items(bar);
        container.on_key_down(cx.listener(move |workbench, event: &KeyDownEvent, window, cx| workbench.action_bar_key(bar, vertical, event, window, cx)))
    }

    /// One item of the bar: it takes the focus, keeps a mouse press from taking it (actionViewItems.ts stops the
    /// mouse down), and draws the focused label's 1px `focusBorder` outline (workbench.css) inside it. `own_tab_stop`:
    /// the item is a tab stop of its own, as each tab's close actions (one action bar per tab).
    pub(super) fn action_bar_item(&self, bar: &'static str, key: &str, item: Stateful<Div>, cx: &App) -> Stateful<Div> {
        self.action_bar_item_with_tab_stop(bar, key, false, item, cx)
    }

    pub(super) fn action_bar_item_with_tab_stop(&self, bar: &'static str, key: &str, own_tab_stop: bool, item: Stateful<Div>, cx: &App) -> Stateful<Div> {
        let focus = self.action_bar_focus(bar, key, cx);
        let tab_stop = own_tab_stop || self.is_roving_tab_stop(bar, &focus);
        let drawn = self.action_bars.drawn.clone();
        let border = self.theme.color("focusBorder");
        let painted = focus.clone();
        // `activity_item_focus_indicator` draws the activity bar's, which depends on the item being checked.
        let own_indicator = bar == "activity";
        item.relative()
            .track_focus(&focus.clone().tab_stop(tab_stop))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(
                canvas(move |bounds, _, _| drawn.borrow_mut().entry(bar).or_default().push(DrawnItem { focus, bounds }), move |bounds, _, window, _| {
                    if let Some(border) = border.filter(|_| !own_indicator && painted.is_focused(window)) {
                        window.paint_quad(outline(bounds, border, BorderStyle::Solid));
                    }
                })
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }

    /// actionbar.ts `setFocusable`/`focus`: the item with `tabIndex = 0`, the bar's `focusedItem`, else its first item.
    /// A bar not drawn yet makes every item a stop for its first frame.
    fn is_roving_tab_stop(&self, bar: &'static str, focus: &FocusHandle) -> bool {
        let drawn = self.action_bars.drawn.borrow();
        let previous = self.action_bars.previous.borrow();
        let Some(items) = drawn.get(bar).filter(|items| !items.is_empty()).or_else(|| previous.get(bar)) else { return true };
        let last = self.action_bars.last.get(bar).filter(|last| items.iter().any(|item| &item.focus == *last));
        last.unwrap_or(&items[0].focus) == focus
    }

    /// activityaction.css: a focused checked activity item's label has a rounded `focusBorder` outline outside it, an
    /// unchecked one the 2px `activityBar.activeBorder` indicator on its left edge.
    pub(super) fn activity_item_focus_indicator(&self, key: &str, checked: bool, cx: &App) -> impl IntoElement {
        let focus = self.action_bar_focus("activity", key, cx);
        let border = self.theme.color("focusBorder");
        let indicator = self.theme.color("activityBar.activeBorder");
        canvas(|_, _, _| {}, move |bounds, _, window, _| {
            if !focus.is_focused(window) {
                return;
            }
            let quad = match (checked, border, indicator) {
                (true, Some(border), _) => outline(bounds.dilate(px(1.)), border, BorderStyle::Solid).corner_radii(px(4.)),
                (false, _, Some(indicator)) => fill(Bounds::new(bounds.origin, gpui::size(px(2.), bounds.size.height)), indicator),
                _ => return,
            };
            window.paint_quad(quad);
        })
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    pub(super) fn action_bar_focus(&self, bar: &'static str, key: &str, cx: &App) -> FocusHandle {
        self.action_bars.handles.borrow_mut().entry((bar, key.to_owned())).or_insert_with(|| cx.focus_handle()).clone()
    }

    /// `bar` of an editor window's part, with its own items and focus.
    pub(super) fn part_action_bar(&self, bar: &'static str, part: u32) -> &'static str {
        // shortcut: leaks one short name per bar and editor window opened; make bar names owned if windows churn.
        self.action_bars.part_bars.borrow_mut().entry((bar, part)).or_insert_with(|| format!("{bar}-{part}").leak())
    }

    /// Forgets the items the last frame drew in a bar drawn without `action_bar`'s container.
    pub(super) fn forget_action_bar_items(&self, bar: &'static str) {
        let drawn = self.action_bars.drawn.borrow_mut().insert(bar, Vec::new());
        if let Some(drawn) = drawn.filter(|items| !items.is_empty()) {
            self.action_bars.previous.borrow_mut().insert(bar, drawn);
        }
    }

    /// How many items of the bar the last frame drew: a bar forgotten before the frame drew its items once. The
    /// glass-button test that uses it runs where a custom title bar has a left area; macOS has none.
    #[cfg(all(test, not(target_os = "macos")))]
    pub(super) fn drawn_action_bar_item_count(&self, bar: &'static str) -> usize {
        self.action_bars.drawn.borrow().get(bar).map_or(0, Vec::len)
    }

    /// Where the last frame drew the bar's item `key`.
    pub(super) fn drawn_action_bar_item_bounds(&self, bar: &'static str, key: &str, cx: &App) -> Bounds<Pixels> {
        let focus = self.action_bar_focus(bar, key, cx);
        self.action_bars.drawn.borrow()[bar].iter().find(|item| item.focus == focus).expect("an item the last frame drew").bounds
    }

    /// The span of the bar's items the last frame drew.
    pub(super) fn drawn_action_bar_extent(&self, bar: &'static str) -> Option<Bounds<Pixels>> {
        let drawn = self.action_bars.drawn.borrow();
        let items = drawn.get(bar)?;
        Some(items.first()?.bounds.union(&items.last()?.bounds))
    }

    /// The key of the first or last item the last frame drew in the bar.
    pub(super) fn drawn_action_bar_end(&self, bar: &'static str, first: bool) -> Option<String> {
        let drawn = self.action_bars.drawn.borrow();
        let items = drawn.get(bar)?;
        let focus = &if first { items.first() } else { items.last() }?.focus;
        self.action_bars.handles.borrow().iter().find(|((handle_bar, _), handle)| *handle_bar == bar && *handle == focus).map(|((_, key), _)| key.clone())
    }

    /// The bar's items the last frame drew, in their order.
    #[cfg(test)]
    pub(super) fn drawn_action_bar_items(&self, bar: &'static str) -> Vec<FocusHandle> {
        self.action_bars.drawn.borrow().get(bar).map(|items| items.iter().map(|item| item.focus.clone()).collect()).unwrap_or_default()
    }

    /// actionbar.ts `focus()`: the item that last had the focus, else the first.
    pub(super) fn focus_action_bar(&mut self, bar: &'static str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let drawn = self.action_bars.drawn.borrow();
        let Some(items) = drawn.get(bar).filter(|items| !items.is_empty()) else { return false };
        let last = self.action_bars.last.get(bar).and_then(|last| items.iter().find(|item| &item.focus == last));
        let focus = last.unwrap_or(&items[0]).focus.clone();
        drop(drawn);
        window.focus(&focus, cx);
        self.action_bars.last.insert(bar, focus);
        true
    }

    /// `activitybarPart.ts` `this.focus(index)` with the last visible pane composite's index: the last item of `bar`.
    pub(super) fn focus_action_bar_last(&mut self, bar: &'static str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let drawn = self.action_bars.drawn.borrow();
        let Some(focus) = drawn.get(bar).and_then(|items| items.last()).map(|item| item.focus.clone()) else { return false };
        drop(drawn);
        window.focus(&focus, cx);
        self.action_bars.last.insert(bar, focus);
        true
    }

    /// actionbar.ts `onKeyDown`: the previous and next keys of the orientation move (looping around unless the bar
    /// sets `preventLoopNavigation`, as the activity bar's bars do), Home and End jump.
    fn action_bar_key(&mut self, bar: &'static str, vertical: bool, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (current, last) = {
            let drawn = self.action_bars.drawn.borrow();
            let Some(items) = drawn.get(bar) else { return };
            let Some(current) = items.iter().position(|item| item.focus.is_focused(window)) else { return };
            (current, items.len() - 1)
        };
        let compact_shown = self.action_bars.drawn.borrow().get("activity-menubar").is_some_and(|items| !items.is_empty());
        if !event.keystroke.modifiers.modified() {
            match activity_bar_key_action(bar, event.keystroke.key.as_str(), current, last) {
                Some(ActivityBarKeyAction::FocusActivityBar) => {
                    let focused = self.focus_action_bar("activity", window, cx);
                    if focused {
                        cx.stop_propagation();
                    }
                    return;
                }
                Some(ActivityBarKeyAction::FocusGlobalActivityBar) => {
                    let focused = self.focus_action_bar("global-activity", window, cx);
                    if focused {
                        cx.stop_propagation();
                    }
                    return;
                }
                Some(ActivityBarKeyAction::FocusLastActivityItem) => {
                    let focused = self.focus_action_bar_last("activity", window, cx);
                    if focused {
                        cx.stop_propagation();
                    }
                    return;
                }
                Some(ActivityBarKeyAction::ToggleCompactMenu) => {
                    if compact_shown {
                        let handle = self.action_bar_focus("activity-menubar", "menu", cx);
                        self.toggle_compact_menu_focus(handle, window, cx);
                        cx.stop_propagation();
                    }
                    return;
                }
                None => {}
            }
        }
        let prevent_loop = matches!(bar, "activity" | "activity-menubar" | "global-activity");
        let (previous, next) = if vertical { ("up", "down") } else { ("left", "right") };
        let target = match event.keystroke.key.as_str() {
            key if key == previous => if current == 0 { if prevent_loop { return } else { last } } else { current - 1 },
            key if key == next => if current == last { if prevent_loop { return } else { 0 } } else { current + 1 },
            "home" => 0,
            "end" => last,
            _ => return,
        };
        let focus = {
            let drawn = self.action_bars.drawn.borrow();
            drawn[bar][target].focus.clone()
        };
        cx.stop_propagation();
        window.focus(&focus, cx);
        self.action_bars.last.insert(bar, focus);
        self.dismiss_hover(cx);
        self.hover_focused_action_item(window, cx);
    }

    /// The bar holding the focused item.
    pub(super) fn focused_action_bar(&self, window: &Window) -> Option<&'static str> {
        let drawn = self.action_bars.drawn.borrow();
        drawn.iter().find(|(_, items)| items.iter().any(|item| item.focus.is_focused(window))).map(|(bar, _)| *bar)
    }

    /// The focused bar item's bounds as last drawn.
    pub(super) fn focused_action_bar_item(&self, window: &Window) -> Option<Bounds<Pixels>> {
        let drawn = self.action_bars.drawn.borrow();
        drawn.values().flatten().find(|item| item.focus.is_focused(window)).map(|item| item.bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::{ActivityBarKeyAction as A, activity_bar_key_action as action};

    #[test]
    fn activity_bar_cross_bar_arrows_follow_activitybar_part_listeners() {
        assert_eq!(action("activity-menubar", "down", 0, 0), Some(A::FocusActivityBar));
        assert_eq!(action("activity-menubar", "right", 0, 0), Some(A::FocusActivityBar));
        assert_eq!(action("activity-menubar", "up", 0, 0), None);
        assert_eq!(action("activity-menubar", "left", 0, 0), None);

        assert_eq!(action("activity", "down", 0, 2), None, "Down with a next item moves inside the activity bar");
        assert_eq!(action("activity", "down", 2, 2), Some(A::FocusGlobalActivityBar));
        assert_eq!(action("activity", "right", 0, 2), Some(A::FocusGlobalActivityBar));
        assert_eq!(action("activity", "up", 0, 2), Some(A::ToggleCompactMenu));
        assert_eq!(action("activity", "up", 1, 2), None, "Up with a previous item moves inside the activity bar");
        assert_eq!(action("activity", "left", 1, 2), Some(A::ToggleCompactMenu));

        assert_eq!(action("global-activity", "up", 0, 0), Some(A::FocusLastActivityItem));
        assert_eq!(action("global-activity", "left", 0, 0), Some(A::FocusLastActivityItem));
        assert_eq!(action("global-activity", "down", 0, 0), None);

        assert_eq!(action("editor-actions", "down", 2, 2), None);
    }
}
