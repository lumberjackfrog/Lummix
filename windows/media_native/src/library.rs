use crate::{processes, source, window_player};
use serde_json::{json, Value};
use std::{
    cell::Cell,
    collections::{hash_map::DefaultHasher, HashMap, HashSet},
    hash::{Hash, Hasher},
    thread::sleep,
    time::{Duration, Instant},
};
use windows::{
    core::{Result, BSTR, VARIANT},
    Win32::{
        Foundation::{HWND, POINT, RECT},
        System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
        UI::{
            Accessibility::{
                CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCondition,
                IUIAutomationElement, IUIAutomationElementArray, IUIAutomationGridItemPattern,
                IUIAutomationInvokePattern, IUIAutomationScrollPattern,
                ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement, ScrollAmount_NoAmount,
                ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, TreeScope,
                TreeScope_Children, TreeScope_Descendants, UIA_AriaPropertiesPropertyId,
                UIA_AriaRolePropertyId, UIA_AutomationIdPropertyId,
                UIA_BoundingRectanglePropertyId, UIA_GridItemPatternId, UIA_GridItemRowPropertyId,
                UIA_InvokePatternId, UIA_IsEnabledPropertyId,
                UIA_IsInvokePatternAvailablePropertyId, UIA_NamePropertyId, UIA_ScrollPatternId,
                UIA_ValueValuePropertyId, UIA_PROPERTY_ID,
            },
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, GetLastInputInfo, LASTINPUTINFO, VK_LBUTTON, VK_LWIN, VK_MBUTTON,
                VK_MENU, VK_RBUTTON, VK_RWIN, VK_TAB,
            },
            WindowsAndMessaging::{
                GetAncestor, GetCursorPos, GetForegroundWindow, GetWindow, GetWindowPlacement,
                IsIconic, IsWindow, SetForegroundWindow, SetWindowPlacement, SetWindowPos,
                ShowWindowAsync, WindowFromPoint, GA_ROOT, GW_HWNDPREV, HWND_BOTTOM,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE,
                WINDOWPLACEMENT,
            },
        },
    },
};

const MAX_RESULTS: usize = 64;
const OBSERVE_TIMEOUT: Duration = Duration::from_millis(1_500);
const OBSERVE_STEP: Duration = Duration::from_millis(55);
const LIBRARY_NAMES: &[&str] = &["Your Library", "Tu biblioteca"];
const OPEN_NAMES: &[&str] = &["Open Your Library", "Abrir Tu biblioteca"];
const MINIMIZE_NAMES: &[&str] = &["Minimize Your Library", "Minimizar Tu biblioteca"];
const EXPAND_NAMES: &[&str] = &[
    "Expand Your Library",
    "Ampliar Tu biblioteca",
    "Expandir Tu biblioteca",
];

fn error(reason: &str) -> Value {
    json!({"error": reason})
}

fn compact_key(input: impl Hash) -> String {
    let mut hash = DefaultHasher::new();
    input.hash(&mut hash);
    format!("{:016x}", hash.finish())
}

fn clip(value: &str) -> String {
    value.trim().chars().take(256).collect()
}

fn collection_id(text: &str) -> Option<&str> {
    let (kind, id) = text.split_once(':')?;
    (matches!(kind, "playlist" | "album")
        && id.len() == 22
        && id.bytes().all(|value| value.is_ascii_alphanumeric()))
    .then_some(text)
}

// Spotify defers virtual rows while minimized. UI Automation can also activate
// Spotify while invoking a card or track, so navigation and play both use this guard.
struct BackgroundRender {
    window: HWND,
    pid: u32,
    created: f64,
    placement: WINDOWPLACEMENT,
    preceding: Option<HWND>,
    foreground: HWND,
    input: Option<u32>,
    minimized: bool,
    reordered: bool,
    invoke_activation: Cell<bool>,
    restored_area: RECT,
}

fn placement(window: HWND) -> Result<WINDOWPLACEMENT> {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(window, &mut placement)? };
    Ok(placement)
}

fn last_input() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe { GetLastInputInfo(&mut info) }
        .as_bool()
        .then_some(info.dwTime)
}

unsafe fn deliberate_switch(window: HWND, before: Option<u32>) -> bool {
    if before.is_none() || last_input() == before {
        return false;
    }
    let held = |key: u16| GetAsyncKeyState(i32::from(key)) < 0;
    if (held(VK_MENU.0) && held(VK_TAB.0)) || held(VK_LWIN.0) || held(VK_RWIN.0) {
        return true;
    }
    if [VK_LBUTTON, VK_MBUTTON, VK_RBUTTON]
        .iter()
        .any(|key| held(key.0))
    {
        let mut cursor = POINT::default();
        return GetCursorPos(&mut cursor).is_ok()
            && GetAncestor(WindowFromPoint(cursor), GA_ROOT) == window;
    }
    false
}

impl BackgroundRender {
    unsafe fn enter(browser: &Browser) -> Result<Self> {
        let window = browser.window;
        let placement = placement(window)?;
        Ok(Self {
            window,
            pid: browser.pid,
            created: browser.created,
            placement,
            preceding: GetWindow(window, GW_HWNDPREV).ok(),
            foreground: GetForegroundWindow(),
            input: last_input(),
            minimized: IsIconic(window).as_bool(),
            reordered: false,
            invoke_activation: Cell::new(false),
            restored_area: placement.rcNormalPosition,
        })
    }

    unsafe fn observe_invoke(&self, foreground: HWND, input: Option<u32>) {
        if foreground == self.window || foreground != self.foreground {
            return;
        }
        // An Invoke can complete before Chromium activates its top-level window.
        let deadline = Instant::now() + Duration::from_millis(110);
        while Instant::now() < deadline {
            let actual = GetForegroundWindow();
            if actual == self.window {
                if !deliberate_switch(self.window, input) {
                    self.invoke_activation.set(true);
                    if !foreground.0.is_null() && IsWindow(foreground).as_bool() {
                        let _ = SetForegroundWindow(foreground);
                    }
                }
                return;
            }
            if actual != foreground {
                return;
            }
            sleep(Duration::from_millis(12));
        }
    }

    unsafe fn show(&mut self) -> Result<bool> {
        if !self.minimized {
            return Ok(false);
        }
        let behind = if self.foreground.0.is_null() || self.foreground == self.window {
            HWND_BOTTOM
        } else {
            self.foreground
        };
        SetWindowPos(
            self.window,
            behind,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )?;
        self.reordered = true;
        if !ShowWindowAsync(self.window, SW_SHOWNOACTIVATE).as_bool() {
            return Ok(false);
        }
        let until = Instant::now() + Duration::from_millis(650);
        while Instant::now() < until && IsIconic(self.window).as_bool() {
            sleep(OBSERVE_STEP);
        }
        if IsIconic(self.window).as_bool() {
            return Ok(false);
        }
        if self.input.is_some() && self.input == last_input() {
            self.restored_area = placement(self.window)?.rcNormalPosition;
        }
        sleep(Duration::from_millis(100));
        Ok(true)
    }
}

fn preserve_foreground(
    spotify_activated: bool,
    deliberate_switch: bool,
    app_drove_window: bool,
    input_unchanged: bool,
) -> bool {
    spotify_activated && (deliberate_switch || (!app_drove_window && !input_unchanged))
}

impl Drop for BackgroundRender {
    fn drop(&mut self) {
        unsafe {
            if !window_player::verified_owner(self.window, self.pid)
                || !processes::matches_creation(self.pid, self.created)
            {
                return;
            }
            let foreground = GetForegroundWindow();
            let activated = foreground == self.window && self.foreground != self.window;
            let input = last_input();
            let deliberate = deliberate_switch(self.window, self.input);
            // Chromium may activate itself while materializing a scrolled page as
            // well as while opening a card. Mouse movement over another window
            // updates the session's input clock in both cases.
            let app_drove_window = self.reordered || self.invoke_activation.get();
            if preserve_foreground(
                activated,
                deliberate,
                app_drove_window,
                input.is_some() && self.input == input,
            ) {
                // The user may have clicked or switched to Spotify mid-request.
                return;
            }
            if !placement(self.window)
                .is_ok_and(|current| current.rcNormalPosition == self.restored_area)
            {
                return;
            }
            let can_restore_focus =
                activated && !self.foreground.0.is_null() && IsWindow(self.foreground).as_bool();
            if can_restore_focus {
                let _ = SetForegroundWindow(self.foreground);
            }
            if self.minimized && !IsIconic(self.window).as_bool() {
                self.placement.showCmd = SW_SHOWMINNOACTIVE.0 as u32;
                let _ = SetWindowPlacement(self.window, &self.placement);
                if !IsIconic(self.window).as_bool() {
                    let _ = ShowWindowAsync(self.window, SW_SHOWMINNOACTIVE);
                }
            }
            if self.reordered {
                if let Some(preceding) = self.preceding {
                    if IsWindow(preceding).as_bool() {
                        let _ = SetWindowPos(
                            self.window,
                            preceding,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            // Windows may refuse a focus return until Spotify has been minimized.
            if can_restore_focus
                && GetForegroundWindow() != self.foreground
                && !deliberate_switch(self.window, input)
            {
                let _ = SetForegroundWindow(self.foreground);
            }
        }
    }
}

struct Browser {
    ui: IUIAutomation,
    window: HWND,
    pid: u32,
    created: f64,
    document: IUIAutomationElement,
}

impl Browser {
    unsafe fn find(
        &self,
        root: &IUIAutomationElement,
        scope: TreeScope,
        role: &str,
    ) -> Result<Vec<IUIAutomationElement>> {
        find(&self.ui, root, scope, role)
    }

    unsafe fn library(
        &self,
        focus: Option<&BackgroundRender>,
    ) -> Result<Option<IUIAutomationElement>> {
        // Spotify can move through three sidebar layouts: closed, icons and
        // full library. Only the full view exposes stable collection IDs.
        let mut opened = false;
        let mut expanded = false;
        let until = Instant::now() + OBSERVE_TIMEOUT * 2;
        loop {
            let mut invoked = false;
            let navigations = self.find(&self.document, TreeScope_Descendants, "navigation")?;
            let mut grids = Vec::new();
            for navigation in &navigations {
                for role in ["treegrid", "grid"] {
                    for grid in self.find(navigation, TreeScope_Descendants, role)? {
                        if named(&grid, LIBRARY_NAMES)? {
                            grids.push(grid);
                        }
                    }
                }
            }
            match grids.as_slice() {
                [grid] if grid.CurrentAriaRole()?.to_string() == "treegrid" => {
                    return Ok(Some(grid.clone()))
                }
                [_] if focus.is_some() => {
                    let mut buttons = Vec::new();
                    for navigation in &navigations {
                        for button in self.find(navigation, TreeScope_Descendants, "button")? {
                            if !opened && named(&button, OPEN_NAMES)? {
                                buttons.push((button, false));
                            } else if !expanded && named(&button, EXPAND_NAMES)? {
                                buttons.push((button, true));
                            }
                        }
                    }
                    if let [(button, expand)] = buttons.as_slice() {
                        if !self.invoke(button, focus)? {
                            return Ok(None);
                        }
                        invoked = true;
                        if *expand {
                            expanded = true;
                        } else {
                            opened = true;
                        }
                    }
                }
                [] if focus.is_some() && (opened || expanded) => {}
                _ => return Ok(None),
            }
            if Instant::now() >= until {
                return Ok(None);
            }
            // Invoke has already observed foreground changes. Chromium may have
            // finished expanding the sidebar during that interval.
            if !invoked {
                sleep(OBSERVE_STEP);
            }
        }
    }

    unsafe fn displayed_grid(
        &self,
    ) -> Result<Option<(IUIAutomationElement, IUIAutomationElement)>> {
        let mains = self.find(&self.document, TreeScope_Descendants, "main")?;
        let [main] = mains.as_slice() else {
            return Ok(None);
        };
        let grids = self.find(main, TreeScope_Descendants, "grid")?;
        let [grid] = grids.as_slice() else {
            return Ok(None);
        };
        let title = grid.CurrentName()?.to_string();
        if title.trim().is_empty()
            || !self
                .find(main, TreeScope_Descendants, "heading")?
                .iter()
                .any(|heading| {
                    heading
                        .CurrentName()
                        .is_ok_and(|name| name.to_string() == title)
                })
        {
            return Ok(None);
        }
        Ok(Some((main.clone(), grid.clone())))
    }

    unsafe fn reveal_playlist(&self, focus: &BackgroundRender) -> Result<bool> {
        // In the full-library layout an invoked card navigates behind the sidebar.
        // Spotify exposes its own layout button while the whole main pane is hidden.
        if !self.find(&self.document, TreeScope_Descendants, "main")?.is_empty() {
            return Ok(false);
        }
        let mut minimize = None;
        let buttons = CachedQuery::new(&self.ui, "button", &[UIA_NamePropertyId])?;
        for nav in self.find(&self.document, TreeScope_Descendants, "navigation")? {
            for button in buttons.find(&nav, TreeScope_Descendants)? {
                let name = button.CachedName()?.to_string();
                if MINIMIZE_NAMES.iter().any(|item| name.eq_ignore_ascii_case(item)) {
                    if minimize.is_some() {
                        return Ok(false);
                    }
                    minimize = Some(button);
                }
            }
        }
        match minimize {
            Some(button) => self.invoke(&button, Some(focus)),
            None => Ok(false),
        }
    }

    unsafe fn confirmed_grid(&self, collection: &str) -> Result<Option<IUIAutomationElement>> {
        let Some((main, grid)) = self.displayed_grid()? else {
            return Ok(None);
        };
        let title = grid.CurrentName()?.to_string();
        let Some(library) = self.library(None)? else {
            return Ok(None);
        };
        let rows = CachedQuery::new(&self.ui, "treeitem", &[UIA_AriaPropertiesPropertyId])?
            .find(&library, TreeScope_Descendants)?;
        let selected: Vec<_> = rows
            .iter()
            .filter(|row| {
                row.CachedAriaProperties().is_ok_and(|properties| {
                    properties
                        .to_string()
                        .split(';')
                        .any(|property| property == "selected=true")
                })
            })
            .collect();
        let card_ids = |root: &IUIAutomationElement| -> Result<HashSet<String>> {
            Ok(CachedQuery::new(
                &self.ui,
                "gridcell",
                &[UIA_NamePropertyId, UIA_AutomationIdPropertyId],
            )?
            .find(root, TreeScope_Descendants)?
            .iter()
            .filter_map(|cell| {
                let name = cell.CachedName().ok()?.to_string();
                if name != title {
                    return None;
                }
                let automation_id = cell.CachedAutomationId().ok()?.to_string();
                automation_id
                    .strip_prefix("card-title-spotify:")
                    .and_then(collection_id)
                    .map(str::to_owned)
            })
            .collect())
        };
        if let [selected] = selected.as_slice() {
            let ids = card_ids(selected)?;
            return Ok((ids.len() == 1 && ids.contains(collection)).then(|| grid.clone()));
        }
        if !selected.is_empty() || title != "Liked Songs" || !collection.starts_with("playlist:") {
            return Ok(None);
        }
        // Spotify's built-in saved tracks use a dedicated page, and its sidebar
        // card reports selected=false even while the main view is opened.
        let builtin_page = main.CurrentName()?.to_string() == "Spotify \u{2013} Liked Songs";
        let filter_tags = self
            .find(&main, TreeScope_Descendants, "listbox")?
            .iter()
            .any(|element| {
                element
                    .CurrentName()
                    .is_ok_and(|name| name.to_string() == "Liked Songs Filter Tags")
            });
        if !builtin_page || !filter_tags {
            return Ok(None);
        }
        let ids = card_ids(&library)?;
        Ok((ids.len() == 1 && ids.contains(collection)).then(|| grid.clone()))
    }

    unsafe fn invoke(
        &self,
        element: &IUIAutomationElement,
        focus: Option<&BackgroundRender>,
    ) -> Result<bool> {
        if !self.current() || !element.CurrentIsEnabled()?.as_bool() {
            return Ok(false);
        }
        let Ok(action) =
            element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        else {
            return Ok(false);
        };
        let foreground = GetForegroundWindow();
        let input = last_input();
        let result = action.Invoke();
        if let Some(focus) = focus {
            focus.observe_invoke(foreground, input);
        }
        result?;
        Ok(true)
    }

    unsafe fn current(&self) -> bool {
        window_player::verified_owner(self.window, self.pid)
            && processes::matches_creation(self.pid, self.created)
    }

    unsafe fn grid_context(
        &self,
        collection: &str,
        grid: &IUIAutomationElement,
    ) -> Result<Option<String>> {
        let Some(identity) = super::volume::runtime_id(grid)? else {
            return Ok(None);
        };
        let title = grid.CurrentName()?.to_string();
        Ok(Some(format!(
            "{collection}.{}",
            compact_key((
                self.window.0 as usize,
                self.pid,
                self.created.to_bits(),
                collection,
                title,
                identity
            ))
        )))
    }

    unsafe fn scrollable(
        &self,
        element: &IUIAutomationElement,
    ) -> Result<Option<(IUIAutomationElement, IUIAutomationScrollPattern)>> {
        let walker = self.ui.ControlViewWalker()?;
        let mut ancestor = element.clone();
        for _ in 0..12 {
            if ancestor == self.document {
                break;
            }
            if let Ok(pattern) =
                ancestor.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
            {
                if pattern.CurrentVerticallyScrollable()?.as_bool() {
                    return Ok(Some((ancestor, pattern)));
                }
            }
            let Ok(parent) = walker.GetParentElement(&ancestor) else {
                break;
            };
            ancestor = parent;
        }
        Ok(None)
    }

    unsafe fn visible_area(&self, grid: &IUIAutomationElement) -> Result<Option<RECT>> {
        if IsIconic(self.window).as_bool() {
            // Chromium stops remounting virtualized items while minimized.
            // Expose the rows still in the accessibility tree.
            return Ok(None);
        }
        let area = if let Some((scroll, _)) = self.scrollable(grid)? {
            scroll.CurrentBoundingRectangle()?
        } else {
            grid.CurrentBoundingRectangle()?
        };
        Ok((area.bottom > area.top).then_some(area))
    }

    unsafe fn page(
        &self,
        grid: &IUIAutomationElement,
        action: &str,
        read: impl Fn() -> Result<Value>,
    ) -> Result<Value> {
        let before = read()?;
        let forward = action == "next";
        let capability = if forward { "canNext" } else { "canPrevious" };
        if before[capability] != true {
            return Ok(before);
        }
        let Some((_, scroll)) = self.scrollable(grid)? else {
            return Ok(error("page_unavailable"));
        };
        let from = scroll.CurrentVerticalScrollPercent()?;
        let size = scroll.CurrentVerticalViewSize()?;
        if !(0.0..100.0).contains(&size) || !(0.0..=100.0).contains(&from) || !self.current() {
            return Ok(error("page_unavailable"));
        }
        let viewport = 100.0 * size / (100.0 - size);
        let direction = if forward { 1.0 } else { -1.0 };
        let target = (from + direction * viewport * 0.9).clamp(0.0, 100.0);
        if scroll.SetScrollPercent(-1.0, target).is_err() {
            return Ok(error("page_unavailable"));
        }

        let ids: HashSet<_> = before["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["id"].as_str())
            .collect();
        let start = Instant::now();
        let until = start + OBSERVE_TIMEOUT + Duration::from_millis(450);
        let mut retried = false;
        while Instant::now() < until {
            let at = scroll.CurrentVerticalScrollPercent().unwrap_or(from);
            if (at - from).abs() >= 0.03 {
                if let Ok(after) = read() {
                    let new_row = after["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|row| row["id"].as_str())
                        .any(|id| !ids.contains(id));
                    if new_row || (after[capability] == false && after["items"] == before["items"])
                    {
                        return Ok(after);
                    }
                }
            }
            if !retried && start.elapsed() > Duration::from_millis(480) && self.current() {
                // Some Chromium providers accept an absolute offset before emitting
                // any scroll event. A relative increment also wakes virtualized rows.
                let stalled = (at - from).abs() < 0.03;
                let amount = match (forward, stalled) {
                    (true, true) => ScrollAmount_LargeIncrement,
                    (false, true) => ScrollAmount_LargeDecrement,
                    (true, false) => ScrollAmount_SmallIncrement,
                    (false, false) => ScrollAmount_SmallDecrement,
                };
                let _ = scroll.Scroll(ScrollAmount_NoAmount, amount);
                retried = true;
            }
            sleep(OBSERVE_STEP);
        }

        // Keep the prior page usable if the provider shifts its scrollbar
        // without making the newly visible rows available.
        let last = scroll.CurrentVerticalScrollPercent().unwrap_or(from);
        if self.current() {
            let _ = scroll.SetScrollPercent(-1.0, from);
        }
        Ok(json!({"error":"page_unavailable", "diagnostic":{
            "phase":if (last - from).abs() < 0.03 { "scroll_stalled" } else { "rows_not_available" },
            "from":from, "target":target, "last":last
        }}))
    }

    unsafe fn edges(&self, grid: &IUIAutomationElement) -> Result<(bool, bool)> {
        if IsIconic(self.window).as_bool() {
            return Ok((false, false));
        }
        let Some((_, scroll)) = self.scrollable(grid)? else {
            return Ok((false, false));
        };
        let percent = scroll.CurrentVerticalScrollPercent()?;
        Ok((percent > 0.03, (0.0..99.97).contains(&percent)))
    }

    unsafe fn collections(
        &self,
        grid: &IUIAutomationElement,
        visible_only: bool,
    ) -> Result<Vec<Collection>> {
        let area = self.visible_area(grid)?;
        let mut titles = Vec::new();
        let mut subtitles = HashMap::new();
        let mut ids = HashSet::new();
        let cells = CachedQuery::new(
            &self.ui,
            "gridcell",
            &[
                UIA_AutomationIdPropertyId,
                UIA_NamePropertyId,
                UIA_BoundingRectanglePropertyId,
            ],
        )?;
        for cell in cells.find(grid, TreeScope_Descendants)? {
            let automation_id = cell.CachedAutomationId()?.to_string();
            if let Some(id) = automation_id
                .strip_prefix("card-subtitle-spotify:")
                .and_then(collection_id)
            {
                subtitles.insert(id.to_owned(), clip(&cell.CachedName()?.to_string()));
            } else if let Some(id) = automation_id
                .strip_prefix("card-title-spotify:")
                .and_then(collection_id)
            {
                if !ids.insert(id.to_owned()) {
                    continue;
                }
                let title = cell.CachedName()?.to_string();
                if title.trim().is_empty() {
                    continue;
                }
                let intersects = area.is_none_or(|area| {
                    cell.CachedBoundingRectangle()
                        .is_ok_and(|rect| intersects_vertical(area, rect))
                });
                if !visible_only || intersects {
                    titles.push((id.to_owned(), title, cell));
                }
            }
        }
        Ok(titles
            .into_iter()
            .take(MAX_RESULTS)
            .map(|(id, title, cell)| Collection {
                subtitle: subtitles.remove(&id).unwrap_or_default(),
                id,
                title,
                cell,
            })
            .collect())
    }

    unsafe fn list(&self, grid: &IUIAutomationElement) -> Result<Value> {
        let (previous, next) = self.edges(grid)?;
        let items: Vec<Value> = self
            .collections(grid, true)?
            .into_iter()
            .map(|row| json!({"id":row.id, "title":clip(&row.title), "subtitle":row.subtitle}))
            .collect();
        Ok(json!({
            "view":"library", "label":clip(&grid.CurrentName()?.to_string()), "items":items,
            "canPrevious":previous, "canNext":next
        }))
    }

    unsafe fn open(&self, id: &str, focus: &BackgroundRender) -> Result<Value> {
        if let Some(grid) = self.confirmed_grid(id)? {
            if let Some(context) = self.grid_context(id, &grid)? {
                return self.track_page(&grid, &context);
            }
        }
        let Some(sidebar) = self.library(Some(focus))? else {
            return Ok(error("stale_view"));
        };
        let rows = self.collections(&sidebar, true)?;
        let matches: Vec<_> = rows.iter().filter(|row| row.id == id).collect();
        let [collection] = matches.as_slice() else {
            return Ok(error("stale_item"));
        };
        let prior = if let Some((_, grid)) = self.displayed_grid()? {
            self.grid_context(id, &grid)?
        } else {
            None
        };
        if collection.cell.CurrentAutomationId()?.to_string() != format!("card-title-spotify:{id}")
            || collection.cell.CurrentName()?.to_string() != collection.title
            || !self.invoke(&collection.cell, Some(focus))?
        {
            return Ok(
                json!({"error":"collection_unavailable","diagnostic":{"phase":"open_card"}}),
            );
        }
        let until = Instant::now() + OBSERVE_TIMEOUT * 2;
        let mut phase = "waiting_for_grid";
        let mut fresh = None;
        let mut refresh_after = Instant::now();
        // Invoking a full-library card can collapse Spotify's sidebar asynchronously.
        // Pressing its layout toggle during that transition can reopen the library
        // immediately after we return the track rows.
        let reveal_after = Instant::now() + Duration::from_millis(350);
        let mut tried_refresh = false;
        let mut revealed = false;
        while Instant::now() < until {
            let active = fresh.as_ref().unwrap_or(self);
            if let Ok(Some((_, grid))) = active.displayed_grid() {
                let title = grid
                    .CurrentName()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let context = self.grid_context(id, &grid).ok().flatten();
                // Expanding Spotify's full library can hide its sidebar IDs as soon
                // as the verified collection opens. Bind to the new grid instance.
                phase = if title != collection.title {
                    "waiting_for_title"
                } else if context == prior {
                    "same_grid"
                } else if let Some(context) = &context {
                    match active.track_page(&grid, context) {
                        Ok(page)
                            if page["items"]
                                .as_array()
                                .is_some_and(|rows| !rows.is_empty()) =>
                        {
                            return Ok(page)
                        }
                        Ok(_) => "waiting_for_rows",
                        Err(_) => "reading_rows",
                    }
                } else {
                    "missing_grid_id"
                };
            } else if Instant::now() >= refresh_after {
                if !revealed && Instant::now() >= reveal_after {
                    revealed = active.reveal_playlist(focus).unwrap_or(false);
                }
                // The verified card can replace its entire document before the
                // foreground guard returns. Try that document immediately, then
                // back off if the new main/grid has not materialized yet.
                let delay = if tried_refresh { 400 } else { 240 };
                tried_refresh = true;
                refresh_after = Instant::now() + Duration::from_millis(delay);
                if let Some(browser) = connect(self.window.0 as u64, self.pid).ok().flatten() {
                    fresh = Some(browser);
                    continue;
                }
            }
            sleep(OBSERVE_STEP);
        }
        Ok(json!({"error":"collection_unavailable","diagnostic":{"phase":phase}}))
    }

    unsafe fn tracks(
        &self,
        grid: &IUIAutomationElement,
        context: &str,
        wanted: Option<&str>,
    ) -> Result<Vec<Track>> {
        let area = self.visible_area(grid)?;
        // Position is only a lookup hint. The context, label and artist must
        // still match even if Spotify reorders or recycles its visible rows.
        let hint = wanted
            .and_then(|id| id.split_once('-'))
            .and_then(|(n, _)| n.parse::<i32>().ok());
        let rows = CachedQuery::new(
            &self.ui,
            "row",
            &[
                UIA_BoundingRectanglePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_AriaPropertiesPropertyId,
            ],
        )?;
        let cells = CachedQuery::new(
            &self.ui,
            "gridcell",
            &[UIA_GridItemRowPropertyId, UIA_NamePropertyId],
        )?;
        let mut details = CachedQuery::new(
            &self.ui,
            "link",
            &[
                UIA_AriaRolePropertyId,
                UIA_NamePropertyId,
                UIA_ValueValuePropertyId,
            ],
        )?;
        let badge_roles = self.ui.CreateOrCondition(
            &role_condition(&self.ui, "img")?,
            &role_condition(&self.ui, "group")?,
        )?;
        details.condition = self.ui.CreateOrCondition(&details.condition, &badge_roles)?;
        let controls = CachedQuery::new(
            &self.ui,
            "button",
            &[
                UIA_NamePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_AriaPropertiesPropertyId,
                UIA_IsInvokePatternAvailablePropertyId,
            ],
        )?;
        let mut tracks = Vec::new();
        let mut positions = HashSet::new();
        for row in rows.find(grid, TreeScope_Descendants)? {
            if area.is_some_and(|area| {
                !row.CachedBoundingRectangle()
                    .is_ok_and(|rect| intersects_vertical(area, rect))
            }) {
                continue;
            }
            let row_cells = cells.find(&row, TreeScope_Children)?;
            let [index, track, ..] = row_cells.as_slice() else {
                continue;
            };
            // An unsupported grid position has no integer value. Never use
            // UIA's default zero as the identity of a missing GridItem.
            let Ok(position) =
                i32::try_from(&index.GetCachedPropertyValueEx(UIA_GridItemRowPropertyId, true)?)
            else {
                continue;
            };
            if position < 0 || !positions.insert(position) {
                continue;
            }
            if hint.is_some_and(|expected| position != expected) {
                continue;
            }
            let label = track.CachedName()?.to_string();
            if label.trim().is_empty() {
                continue;
            }
            let mut artists = Vec::new();
            let mut badges = Vec::new();
            for element in details.find(track, TreeScope_Descendants)? {
                match element.CachedAriaRole()?.to_string().as_str() {
                    "link" => {
                        let href = BSTR::try_from(
                            &element.GetCachedPropertyValue(UIA_ValueValuePropertyId)?,
                        )
                        .unwrap_or_default()
                        .to_string();
                        if href.starts_with("https://xpui.app.spotify.com/artist/")
                            || href.starts_with("https://open.spotify.com/artist/")
                        {
                            artists.push(element.CachedName()?.to_string());
                        }
                    }
                    "img" | "group" => {
                        let badge = element.CachedName()?.to_string();
                        if !badge.trim().is_empty() {
                            badges.push(badge);
                        }
                    }
                    _ => {}
                }
            }
            let artist = artists.join(", ");
            let digest = compact_key((context, position, &label, &artist));
            let key = format!("{position}-{digest}");
            if wanted.is_some_and(|id| id != key && id != digest) {
                continue;
            }
            let buttons = controls.find(index, TreeScope_Descendants)?;
            let (title, action) = if let [button] = buttons.as_slice() {
                let name = button.CachedName()?.to_string();
                let title = verified_row_title(&label, &artists, &badges, Some(&name));
                let available = cached_enabled(&row)?
                    && cached_enabled(button)?
                    && bool::try_from(
                        &button.GetCachedPropertyValue(UIA_IsInvokePatternAvailablePropertyId)?,
                    )
                    .unwrap_or(false);
                (title, button_action(&name, title, &artists, available))
            } else {
                (verified_row_title(&label, &artists, &badges, None), None)
            };
            // Keep the identity stable when Spotify toggles the playback button.
            tracks.push(Track {
                key,
                title: title.unwrap_or(label.trim()).to_owned(),
                artists,
                play: buttons
                    .into_iter()
                    .next()
                    .filter(|_| action == Some(PlaybackAction::Play)),
                playing: action == Some(PlaybackAction::Pause),
                row,
                index: index.clone(),
                position,
                label,
                title_cell: track.clone(),
            });
            if wanted.is_some() || tracks.len() >= MAX_RESULTS {
                break;
            }
        }
        Ok(tracks)
    }

    unsafe fn track_page(&self, grid: &IUIAutomationElement, context: &str) -> Result<Value> {
        let tracks = self.tracks(grid, context, None)?;
        let items: Vec<Value> = tracks
            .into_iter()
            .map(|row| {
                json!({"id":row.key, "title":clip(&row.title), "subtitle":clip(&row.artists.join(", ")),
                "playable":row.play.is_some(), "playing":row.playing})
            })
            .collect();
        let (previous, next) = self.edges(grid)?;
        Ok(json!({
            "view":"tracks", "label":clip(&grid.CurrentName()?.to_string()), "context":context,
            "items":items, "canPrevious":previous, "canNext":next
        }))
    }

    unsafe fn track_action(
        &self,
        action: &str,
        context: &str,
        id: Option<&str>,
        focus: &BackgroundRender,
    ) -> Result<Value> {
        let Some((collection, _)) = context.split_once('.') else {
            return Ok(error("stale_view"));
        };
        if collection_id(collection).is_none() {
            return Ok(error("stale_view"));
        }
        let Some((_, grid)) = self.displayed_grid()? else {
            return Ok(error("stale_view"));
        };
        if self.grid_context(collection, &grid)?.as_deref() != Some(context) {
            return Ok(error("stale_view"));
        }
        match action {
            "read" => {}
            "next" | "previous" => {
                return self.page(&grid, action, || self.track_page(&grid, context));
            }
            "play" => {
                let Some(id) = id else {
                    return Ok(error("bad_request"));
                };
                let rows = self.tracks(&grid, context, Some(id))?;
                let [track] = rows.as_slice() else {
                    return Ok(error("stale_item"));
                };
                if track.playing {
                    return Ok(json!({"id":id, "playing":true}));
                }
                let Some(play) = &track.play else {
                    return Ok(error("track_unavailable"));
                };
                if !self.displayed_grid()?.is_some_and(|(_, grid)| {
                    self.grid_context(collection, &grid)
                        .ok()
                        .flatten()
                        .as_deref()
                        == Some(context)
                }) || track
                    .index
                    .GetCurrentPatternAs::<IUIAutomationGridItemPattern>(UIA_GridItemPatternId)?
                    .CurrentRow()?
                    != track.position
                    || track.title_cell.CurrentName()?.to_string() != track.label
                    || button_action(
                        &play.CurrentName()?.to_string(),
                        Some(&track.title),
                        &track.artists,
                        current_enabled(&track.row)? && current_enabled(play)?,
                    ) != Some(PlaybackAction::Play)
                    || !self.invoke(play, Some(focus))?
                {
                    return Ok(error("stale_item"));
                }
                // An Invoke is an acknowledgement. Reading the button again can
                // confirm playback without refetching every row in the playlist.
                let playing = play.CurrentName().ok().and_then(|name| {
                    button_action(&name.to_string(), Some(&track.title), &track.artists, true)
                }) == Some(PlaybackAction::Pause);
                return Ok(json!({"id":id, "requested":true, "playing":playing}));
            }
            _ => return Ok(error("bad_request")),
        }
        self.track_page(&grid, context)
    }
}

struct Collection {
    id: String,
    title: String,
    subtitle: String,
    cell: IUIAutomationElement,
}

struct Track {
    key: String,
    title: String,
    artists: Vec<String>,
    play: Option<IUIAutomationElement>,
    playing: bool,
    row: IUIAutomationElement,
    index: IUIAutomationElement,
    position: i32,
    label: String,
    title_cell: IUIAutomationElement,
}

fn strip_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let prefix = text.trim_end().strip_suffix(word)?;
    (!word.is_empty() && prefix.ends_with(char::is_whitespace)).then(|| prefix.trim_end())
}

// Each linked artist is an indivisible name, even if it contains a comma or
// conjunction. Only the separators *between those exact names* can vary.
fn strip_artists<'a>(text: &'a str, artists: &[String]) -> Option<&'a str> {
    let (first, rest) = artists.split_first()?;
    let mut prefix = text.trim_end();
    for name in rest.iter().rev() {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let before = prefix.strip_suffix(name)?;
        if let Some(start) = before.trim_end().strip_suffix(',') {
            prefix = start.trim_end();
        } else {
            if !before.ends_with(char::is_whitespace) {
                return None;
            }
            let start = ["and", "y", "&"]
                .into_iter()
                .find_map(|join| strip_word(before, join))?;
            prefix = start.strip_suffix(',').unwrap_or(start).trim_end();
        }
    }
    strip_word(prefix, first.trim())
}

fn row_title<'a>(label: &'a str, artists: &[String], badges: &[String]) -> Option<&'a str> {
    let mut text = label.trim();
    let mut badges = badges.iter().rev();
    if !artists.is_empty() {
        loop {
            if let Some(title) = strip_artists(text, artists) {
                text = title;
                break;
            }
            // A badge may follow the artist links instead of preceding them.
            text = badges.find_map(|badge| strip_word(text, badge))?;
        }
    }
    for badge in badges {
        if let Some(title) = strip_word(text, badge) {
            text = title;
        }
    }
    (!text.is_empty()).then_some(text)
}

fn verified_row_title<'a>(
    label: &'a str,
    artists: &[String],
    badges: &[String],
    button: Option<&str>,
) -> Option<&'a str> {
    let stripped = row_title(label, artists, badges);
    if badges.is_empty() {
        return stripped;
    }
    // A named group or image may be a localized badge, artwork, or part of the actual title.
    // A qualified action in the same index cell can confirm its meaning without guessing.
    if let Some(name) = button.filter(|name| name.trim().contains(char::is_whitespace)) {
        if button_action(name, stripped, artists, true).is_some() {
            return stripped;
        }
        let unstripped = row_title(label, artists, &[]);
        if button_action(name, unstripped, artists, true).is_some() {
            return unstripped;
        }
    }
    // Without an independent title, remove only recognized annotations found in the cell.
    let known = badges
        .iter()
        .filter(|badge| {
            matches!(
                badge.as_str(),
                "Explicit"
                    | "Explícito"
                    | "Explícita"
                    | "Video"
                    | "Vídeo"
                    | "Music video"
                    | "Video musical"
                    | "Vídeo musical"
                    | "Videoclip"
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    row_title(label, artists, &known)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PlaybackAction {
    Play,
    Pause,
}

fn button_action(
    label: &str,
    title: Option<&str>,
    artists: &[String],
    available: bool,
) -> Option<PlaybackAction> {
    let song = title.filter(|title| available && !title.is_empty())?;
    let (verb, text) = label
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((label.trim(), ""));
    let action = match verb {
        "Play" | "Reproducir" => PlaybackAction::Play,
        "Pause" | "Pausar" => PlaybackAction::Pause,
        _ => return None,
    };
    let text = text.trim_start();
    if text.is_empty() {
        return Some(action);
    }
    if let Some(credited_song) = strip_artists(text, artists).and_then(|credit| {
        ["by", "de"]
            .into_iter()
            .find_map(|word| strip_word(credit, word))
    }) {
        return (credited_song == song).then_some(action);
    }
    (text == song).then_some(action)
}

fn enabled(is_enabled: bool, aria: &str) -> bool {
    is_enabled
        && !aria
            .split(';')
            .any(|property| property.trim() == "disabled=true")
}

unsafe fn cached_enabled(element: &IUIAutomationElement) -> Result<bool> {
    Ok(enabled(
        element.CachedIsEnabled()?.as_bool(),
        &element.CachedAriaProperties()?.to_string(),
    ))
}

unsafe fn current_enabled(element: &IUIAutomationElement) -> Result<bool> {
    Ok(enabled(
        element.CurrentIsEnabled()?.as_bool(),
        &element.CurrentAriaProperties()?.to_string(),
    ))
}

fn intersects_vertical(view: RECT, item: RECT) -> bool {
    let overlap = view.bottom.min(item.bottom) - view.top.max(item.top);
    let height = item.bottom - item.top;
    height > 0 && overlap > 0 && overlap * 2 >= height
}

unsafe fn named(element: &IUIAutomationElement, names: &[&str]) -> Result<bool> {
    let name = element.CurrentName()?.to_string();
    Ok(names
        .iter()
        .any(|candidate| name.eq_ignore_ascii_case(candidate)))
}

unsafe fn role_condition(ui: &IUIAutomation, role: &str) -> Result<IUIAutomationCondition> {
    ui.CreatePropertyCondition(UIA_AriaRolePropertyId, &VARIANT::from(BSTR::from(role)))
}

unsafe fn elements(array: IUIAutomationElementArray) -> Result<Vec<IUIAutomationElement>> {
    (0..array.Length()?.clamp(0, 4_096))
        .map(|index| array.GetElement(index))
        .collect()
}

// Chromium is a cross-process UIA provider. Fetch the fields for a role in the
// same search, then read the returned snapshot locally. Full-mode elements
// remain available for the live identity and Invoke checks when a user clicks.
struct CachedQuery {
    condition: IUIAutomationCondition,
    request: IUIAutomationCacheRequest,
}

impl CachedQuery {
    unsafe fn new(ui: &IUIAutomation, role: &str, properties: &[UIA_PROPERTY_ID]) -> Result<Self> {
        let request = ui.CreateCacheRequest()?;
        for &property in properties {
            request.AddProperty(property)?;
        }
        Ok(Self {
            condition: role_condition(ui, role)?,
            request,
        })
    }

    unsafe fn find(
        &self,
        root: &IUIAutomationElement,
        scope: TreeScope,
    ) -> Result<Vec<IUIAutomationElement>> {
        elements(root.FindAllBuildCache(scope, &self.condition, &self.request)?)
    }
}

unsafe fn find(
    ui: &IUIAutomation,
    root: &IUIAutomationElement,
    scope: TreeScope,
    role: &str,
) -> Result<Vec<IUIAutomationElement>> {
    elements(root.FindAll(scope, &role_condition(ui, role)?)?)
}

unsafe fn connect(handle: u64, pid: u32) -> Result<Option<Browser>> {
    let window = HWND(handle as usize as *mut _);
    let verified = source::verified_processes()?;
    let Some((process, _)) = verified.iter().find(|(process, _)| process.pid == pid) else {
        return Ok(None);
    };
    if !window_player::verified_owner(window, pid)
        || !processes::matches_creation(pid, process.created)
    {
        return Ok(None);
    }
    let ui: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
    let root = ui.ElementFromHandle(window)?;
    let documents = find(&ui, &root, TreeScope_Descendants, "document")?;
    let mut spotify = Vec::new();
    for document in documents {
        let url = BSTR::try_from(&document.GetCurrentPropertyValue(UIA_ValueValuePropertyId)?)
            .unwrap_or_default()
            .to_string();
        if url == "https://xpui.app.spotify.com/index.html" {
            spotify.push(document);
        }
    }
    let [document] = spotify.as_slice() else {
        return Ok(None);
    };
    Ok(Some(Browser {
        ui,
        window,
        pid,
        created: process.created,
        document: document.clone(),
    }))
}

pub(super) fn browse(handle: u64, pid: u32, request: &Value) -> Result<Value> {
    unsafe {
        let Some(initial) = connect(handle, pid)? else {
            return Ok(error("library_unavailable"));
        };
        let action = request["action"].as_str();
        let needs_render = matches!(action, Some("list" | "open" | "previous" | "next"));
        let mut render = BackgroundRender::enter(&initial)?;
        let browser = if needs_render && render.show()? {
            let Some(browser) = connect(handle, pid)? else {
                return Ok(error("library_unavailable"));
            };
            browser
        } else {
            initial
        };
        match (action, request["view"].as_str()) {
            (Some("list"), _) => {
                let read = || -> Result<Value> {
                    let Some(grid) = browser.library(Some(&render))? else {
                        return Ok(error("library_unavailable"));
                    };
                    browser.list(&grid)
                };
                // After expanding the sidebar Spotify replaces its UI Automation
                // elements. Reacquire them for the read if the old tree vanished.
                read().or_else(|_| {
                    sleep(OBSERVE_STEP);
                    read()
                })
            }
            (Some("open"), _) => {
                let Some(id) = request["id"].as_str().and_then(collection_id) else {
                    return Ok(error("bad_request"));
                };
                browser.open(id, &render)
            }
            (Some(action @ ("read" | "previous" | "next")), Some("library")) => {
                let Some(grid) = browser.library(None)? else {
                    return Ok(error("stale_view"));
                };
                if action == "read" {
                    browser.list(&grid)
                } else {
                    browser.page(&grid, action, || browser.list(&grid))
                }
            }
            (Some(action @ ("read" | "previous" | "next" | "play")), Some("tracks")) => {
                let Some(context) = request["context"].as_str() else {
                    return Ok(error("bad_request"));
                };
                browser.track_action(action, context, request["id"].as_str(), &render)
            }
            _ => Ok(error("bad_request")),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_user_takeover_while_restoring_self_activation_under_continuous_input() {
        // The regression trace showed that unrelated input advanced while library
        // opening/scrolling activated the temporarily restored Spotify window.
        let restore_for = |deliberate, app_drove_window, input_unchanged| {
            !preserve_foreground(true, deliberate, app_drove_window, input_unchanged)
        };
        assert!(
            restore_for(false, true, false),
            "unrelated input cannot block restoration"
        );
        assert!(
            !restore_for(true, true, false),
            "a deliberate switch keeps Spotify active"
        );
        assert!(
            !restore_for(false, false, false),
            "unattributed activation with input stays active"
        );
        assert!(
            restore_for(false, false, true),
            "activation without input is recoverable"
        );
        assert!(
            !preserve_foreground(false, true, true, false),
            "focus in another window does not prevent re-minimizing Spotify"
        );
    }

    #[test]
    fn matches_only_collection_and_exact_row_actions() {
        use PlaybackAction::{Pause, Play};
        assert!(collection_id("playlist:37i9dQZF1F5p3rmiWPIYgZ").is_some());
        assert!(collection_id("track:37i9dQZF1F5p3rmiWPIYgZ").is_none());
        let artists = ["Artist".to_owned()];
        let action = |label, title| button_action(label, Some(title), &artists, true);
        assert_eq!(action("Play", "Explicit"), Some(Play));
        assert_eq!(action("Pause", "В кармане"), Some(Pause));
        assert_eq!(action("Pause", ""), None);
        assert_eq!(action("Play Song by Artist", "Song"), Some(Play));
        assert_eq!(action("Pause Song by Artist", "Song"), Some(Pause));
        assert_eq!(action("Play Song by Someone Else", "Song"), None);
        assert_eq!(action("Play Another Song by Artist", "Song"), None);
        assert_eq!(action("Play Song by Artist", "Song by Artist"), None);
        assert_eq!(
            action("Play Song by Artist by Artist", "Song by Artist"),
            Some(Play)
        );
        assert_eq!(action("Play Song by Artist", "Song Explicit"), None);
        assert_eq!(action("More options for Song by Artist", "Song"), None);
    }

    #[test]
    fn matches_the_days_remix_for_exact_linked_artists_across_spotify_separators() {
        let artists = ["Chrystal".to_owned(), "NOTION".to_owned()];
        let name = "The Days - NOTION Remix";
        for cell in [
            "The Days - NOTION Remix Chrystal , NOTION",
            "The Days - NOTION Remix Chrystal, NOTION",
            "The Days - NOTION Remix Chrystal\u{a0},\u{a0}NOTION",
            "The Days - NOTION Remix Chrystal and NOTION",
        ] {
            let title = row_title(cell, &artists, &[]);
            assert_eq!(title, Some(name), "{cell}");
            for button in [
                "Play The Days - NOTION Remix by Chrystal, NOTION",
                "Play The Days - NOTION Remix by Chrystal and NOTION",
                "Reproducir The Days - NOTION Remix de Chrystal y NOTION",
            ] {
                assert_eq!(
                    button_action(button, title, &artists, true),
                    Some(PlaybackAction::Play)
                );
            }
            for wrong in [
                "Play The Days by Chrystal, NOTION",
                "Play The Days - NOTION Remix by NOTION, Chrystal",
                "Play The Days - NOTION Remix by Chrystal",
                "Play The Days - NOTION Remix by Chrystal, NOTION2",
                "Play The Days - NOTION Remix by Chrystaland NOTION",
            ] {
                assert_eq!(button_action(wrong, title, &artists, true), None, "{wrong}");
            }
        }
    }

    #[test]
    fn preserves_artist_punctuation_unicode_repeated_names_and_actual_badges() {
        use PlaybackAction::{Pause, Play};
        let artists = ["Tyler, The Creator", "Élan & Co.", "Élan & Co."].map(str::to_owned);
        let cell = "光 by Élan & Co. Explicit Video Tyler, The Creator , Élan & Co. , Élan & Co.";
        let badges = ["Explicit".to_owned(), "Video".to_owned()];
        let title = row_title(cell, &artists, &badges);
        assert_eq!(title, Some("光 by Élan & Co."));
        assert_eq!(
            button_action(
                "Pause 光 by Élan & Co. by Tyler, The Creator, Élan & Co., and Élan & Co.",
                title,
                &artists,
                true
            ),
            Some(Pause)
        );
        assert_eq!(
            button_action(
                "Play 光 by Élan & Co. by Tyler and The Creator, Élan & Co., Élan & Co.",
                title,
                &artists,
                true
            ),
            None
        );
        assert_eq!(
            button_action(
                "Play 光 by Élan & Co. by Tyler, The Creator, Élan & Co.",
                title,
                &artists,
                true
            ),
            None
        );
        let artist = ["Dior".to_owned()];
        assert_eq!(
            row_title("В кармане Explicit Dior Video", &artist, &badges),
            Some("В кармане")
        );
        assert_eq!(
            row_title("Song Explicit Dior", &artist, &[]),
            Some("Song Explicit")
        );
        assert_eq!(
            row_title("Video Video Dior", &artist, &["Video".to_owned()]),
            Some("Video")
        );
        assert_eq!(
            button_action(
                "Play Song Explicit by Dior",
                Some("Song Explicit"),
                &artist,
                true
            ),
            Some(Play)
        );
        let echo = ["Echo".to_owned(), "Echo".to_owned()];
        assert_eq!(row_title("Echo Echo, Echo", &echo, &[]), Some("Echo"));
        assert_eq!(row_title("Echo Other, Echo", &echo, &[]), None);
    }

    #[test]
    fn disabled_or_inconsistent_rows_do_not_become_playable() {
        let artists = ["A".to_owned(), "B".to_owned()];
        assert!(enabled(true, "selected=false;disabled=false"));
        for available in [
            enabled(false, ""),
            enabled(true, "selected=false;disabled=true"),
        ] {
            for label in ["Play", "Play Song by A and B", "Pause"] {
                assert_eq!(
                    button_action(label, Some("Song"), &artists, available),
                    None
                );
            }
        }
        for wrong_cell in [
            "Song A Extra, B",
            "Song B, A",
            "Song AA, B",
            "Song A B",
            "Song",
        ] {
            let title = row_title(wrong_cell, &artists, &[]);
            assert_eq!(title, None);
            assert_eq!(button_action("Play", title, &artists, true), None);
        }
    }

    #[test]
    fn music_video_groups_are_metadata_only_when_the_row_and_control_agree() {
        use PlaybackAction::{Pause, Play};
        for (song, artist) in [
            ("Lucky Man", "The Verve"),
            ("All the Pretty Girls", "KALEO"),
            ("My Silver Lining", "First Aid Kit"),
        ] {
            let artists = [artist.to_owned()];
            let badges = ["Music video".to_owned()];
            let label = format!("{song} Music video {artist}");
            let control = format!("Play {song} by {artist}");
            let title = verified_row_title(&label, &artists, &badges, Some(&control));
            assert_eq!(title, Some(song));
            assert_eq!(button_action(&control, title, &artists, true), Some(Play));
            assert_eq!(button_action(&control, title, &artists, false), None);
            assert_eq!(
                button_action(
                    "Play Another track by Another artist",
                    title,
                    &artists,
                    true
                ),
                None
            );
        }
        let artists = ["The Verve".to_owned()];
        for badge in ["Vídeo musical", "Video musical", "Videoclip", "Clip vidéo"] {
            let badges = [badge.to_owned()];
            let label = format!("Lucky Man {badge} The Verve");
            let control = "Pausar Lucky Man de The Verve";
            let title = verified_row_title(&label, &artists, &badges, Some(control));
            assert_eq!(title, Some("Lucky Man"));
            assert_eq!(button_action(control, title, &artists, true), Some(Pause));
        }
        let label = "Lucky Man Music video The Verve";
        let badges = ["Music video".to_owned()];
        let literal = "Play Lucky Man Music video by The Verve";
        assert_eq!(
            verified_row_title(label, &artists, &badges, Some(literal)),
            Some("Lucky Man Music video")
        );
        assert_eq!(
            verified_row_title(label, &artists, &[], Some("Play")),
            Some("Lucky Man Music video")
        );
        assert_eq!(
            verified_row_title(
                "Lucky Man Unknown The Verve",
                &artists,
                &["Unknown".to_owned()],
                Some("Play")
            ),
            Some("Lucky Man Unknown")
        );
        assert_eq!(
            button_action(
                "Reproducir Lucky Man de Otra persona",
                Some("Lucky Man"),
                &artists,
                true
            ),
            None
        );
        assert_eq!(
            button_action(
                "More options for Lucky Man by The Verve",
                Some("Lucky Man"),
                &artists,
                true
            ),
            None
        );
    }

    #[test]
    #[ignore = "read-only timing of the currently displayed Spotify track grid"]
    fn measures_the_current_spotify_track_grid_without_navigation() {
        let _apartment = crate::Apartment::enter().unwrap();
        let windows = window_player::visible_windows().unwrap();
        let verified = source::verified_processes().unwrap();
        let matches: Vec<_> = windows
            .as_array()
            .unwrap()
            .iter()
            .filter(|window| verified.iter().any(|(process, _)| window[1] == process.pid))
            .collect();
        let [window] = matches.as_slice() else {
            panic!("Expected one Spotify window")
        };
        let handle = window[0].as_u64().unwrap();
        let pid = window[1].as_u64().unwrap() as u32;
        let browser = unsafe { connect(handle, pid) }.unwrap().unwrap();
        let (_, grid) = unsafe { browser.displayed_grid() }
            .unwrap()
            .expect("Open track grid");
        let title = unsafe { grid.CurrentName() }.unwrap().to_string();
        // The context only salts the read-only IDs. No sidebar expansion or collection selection
        // is needed to measure the same track page reader used by the normal library route.
        let identity = unsafe { super::super::volume::runtime_id(&grid) }
            .unwrap()
            .unwrap();
        let context = compact_key((title, identity));
        let before = unsafe { GetForegroundWindow() };
        let minimized = unsafe { IsIconic(browser.window) };
        let placement_before = placement(browser.window).unwrap().rcNormalPosition;
        for _ in 0..6 {
            let start = Instant::now();
            let page = unsafe { browser.track_page(&grid, &context) }.unwrap();
            let elapsed = start.elapsed().as_secs_f64() * 1000.;
            let items = page["items"].as_array().unwrap();
            let affected: Vec<_> = items
                .iter()
                .filter(|row| {
                    ["Lucky Man", "All the Pretty Girls", "My Silver Lining"]
                        .iter()
                        .any(|name| {
                            row["title"].as_str().is_some_and(|text| {
                                text == *name || text.starts_with(&format!("{name} "))
                            })
                        })
                })
                .collect();
            println!(
                "SPOTIFY_READ {}",
                json!({"ms":elapsed, "items":items.len(), "matched":affected})
            );
        }
        assert_eq!(before, unsafe { GetForegroundWindow() });
        assert_eq!(minimized, unsafe { IsIconic(browser.window) });
        assert_eq!(
            placement_before,
            placement(browser.window).unwrap().rcNormalPosition
        );
    }

    #[test]
    #[ignore = "navigates a running Spotify library without playing media"]
    fn reads_and_pages_the_installed_spotify_library() {
        let _apartment = crate::Apartment::enter().unwrap();
        let windows = window_player::visible_windows().unwrap();
        let verified = source::verified_processes().unwrap();
        let window = windows
            .as_array()
            .unwrap()
            .iter()
            .find(|window| verified.iter().any(|(process, _)| window[1] == process.pid))
            .unwrap();
        let handle = window[0].as_u64().unwrap();
        let pid = window[1].as_u64().unwrap() as u32;
        let hwnd = HWND(handle as usize as *mut _);
        let call = |request: Value| {
            let foreground = unsafe { GetForegroundWindow() };
            let initial = placement(hwnd).unwrap();
            let minimized = unsafe { IsIconic(hwnd).as_bool() };
            let response = browse(handle, pid, &request)
                .unwrap_or_else(|error| panic!("{} failed: {error}", request["action"]));
            assert_eq!(
                unsafe { GetForegroundWindow() },
                foreground,
                "Library changed foreground"
            );
            assert_eq!(
                unsafe { IsIconic(hwnd).as_bool() },
                minimized,
                "Library changed minimized state"
            );
            assert_eq!(
                placement(hwnd).unwrap().rcNormalPosition,
                initial.rcNormalPosition,
                "Library changed placement"
            );
            response
        };
        let start = Instant::now();
        let library = call(json!({"action":"list"}));
        assert_eq!(library["view"], "library", "{library}");
        let items = library["items"].as_array().unwrap();
        assert!(!items.is_empty(), "{library}");
        let picked = items
            .iter()
            .find(|item| item["title"] == "Liked Songs")
            .unwrap_or(&items[0]);
        let tracks = call(json!({"action":"open","id":picked["id"]}));
        assert_eq!(tracks["view"], "tracks", "{tracks}");
        let context = &tracks["context"];
        let count = tracks["items"].as_array().unwrap().len();
        assert!(count > 0, "{tracks}");
        assert!(
            tracks["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|track| track["playable"] == true),
            "{tracks}"
        );
        if tracks["canNext"] == true {
            let next = call(json!({"action":"next","view":"tracks","context":context}));
            assert_eq!(next["view"], "tracks", "{next}");
            assert_eq!(next["context"], *context);
            assert_ne!(next["items"], tracks["items"]);
            let prev = call(json!({"action":"previous","view":"tracks","context":context}));
            assert_eq!(prev["view"], "tracks", "{prev}");
        }
        if library["canNext"] == true {
            let next = call(json!({"action":"next","view":"library"}));
            assert_eq!(next["view"], "library", "{next}");
            assert_ne!(next["items"], library["items"]);
            let prev = call(json!({"action":"previous","view":"library"}));
            assert_eq!(prev["view"], "library", "{prev}");
        }
        eprintln!(
            "Read {} Spotify collections and {} track rows; verified completed paging in {:?}",
            items.len(),
            count,
            start.elapsed()
        );
    }
}
