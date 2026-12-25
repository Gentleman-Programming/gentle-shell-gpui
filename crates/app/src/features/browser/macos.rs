//! The in-app browser on macOS: WKWebView as a subview of the window's
//! content view. AppKit clips nothing GPUI draws, so its layer is rounded to
//! the card body's corners.

use std::ptr::NonNull;

use gentle_core::browser::Profile;

use gpui_kit::{Bounds, Pixels, Window};
use raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};

/// AppKit runs the web view's loop itself.
pub(super) const NEEDS_PUMP: bool = false;

pub(super) fn pump() {}

pub(super) fn page_focused() -> bool {
    false
}

/// The window's content view, which the web view is added to.
pub(super) struct Host(NonNull<std::ffi::c_void>);

impl HasWindowHandle for Host {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::AppKit(AppKitWindowHandle::new(self.0));
        // SAFETY: the app's window outlives the web view.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

pub(super) fn host(window: &Window) -> Result<Host, String> {
    // GPUI's own `Window::window_handle` shadows the trait's.
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::AppKit(handle)) => Ok(Host(handle.ns_view)),
        _ => Err("The browser could not find the app's window.".into()),
    }
}

pub(super) struct NativeView {
    _leader: Option<LeaderMonitor>,
    _edits: Option<EditMonitor>,
    /// Shared with what waits for WebKit to be done with a page in full
    /// screen: its drop, and showing it where it was asked meanwhile.
    webview: std::rc::Rc<wry::WebView>,
    /// Where the page was asked to show while WebKit had it.
    wanted: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    /// GPUI's view, which gets the keyboard back when this view goes.
    host: NonNull<std::ffi::c_void>,
    /// Where it was last placed, and whether it showed.
    placed: Option<(Bounds<Pixels>, bool)>,
}

impl NativeView {
    pub(super) fn new(
        host: Host,
        url: &str,
        background: (u8, u8, u8, u8),
        script: Option<&str>,
        sandbox: Option<&super::Sandbox>,
        profile: &Profile,
        relays: super::Relays,
    ) -> Result<Self, String> {
        use wry::WebViewBuilderExtDarwin as _;
        let builder = wry::WebViewBuilder::new()
            .with_url(url)
            // Runs before the page's own scripts (a device panel names its device).
            .with_initialization_script(script.unwrap_or_default())
            .with_background_color(background)
            .with_visible(false);
        // Each profile is a WebKit data store of its own (macOS 14 and later;
        // earlier, WebKit only has the default one).
        let builder = if profile.is_private() {
            builder.with_incognito(true)
        } else if profile.is_shared() {
            builder
        } else {
            builder.with_data_store_identifier(profile.store_id())
        };
        let builder = super::relay(builder, relays);
        let webview = match sandbox {
            Some(sandbox) => super::isolate(builder, sandbox),
            None => builder,
        }
        .build_as_child(&host)
        .map_err(|error| format!("The browser could not start: {error}"))?;
        round_corners(&webview);
        Ok(Self {
            _leader: None,
            _edits: EditMonitor::install(&webview, host.0),
            webview: std::rc::Rc::new(webview),
            wanted: Default::default(),
            host: host.0,
            placed: None,
        })
    }

    /// WebKit has the page: an element went full screen (a video's own
    /// button), so the page is in a window of WebKit's and a placeholder sits
    /// where it was in the app's, until the page leaves full screen.
    fn in_full_screen(&self) -> bool {
        use wry::WebViewExtMacOS as _;
        full_screen_state(&*self.webview.webview()) != 0
    }

    /// Put the page back in the app's window: WebKit leaves a page it was
    /// asked to take out of full screen (`conceal`) in no window at all.
    fn attach(webview: &wry::WebView, host: NonNull<std::ffi::c_void>) {
        use wry::WebViewExtMacOS as _;
        let page = webview.webview();
        // SAFETY: on the main thread; GPUI's content view outlives the page.
        unsafe {
            if page.superview().is_none() {
                let host: &objc2_app_kit::NSView = host.cast().as_ref();
                host.addSubview(&page);
            }
        }
    }

    /// Watch the page for the surface's leader binding (read at each key,
    /// so a rebind needs no new monitor).
    pub(super) fn watch_pane_leader(&mut self, leader: super::PaneLeaderSlot) {
        if self._leader.is_none() {
            self._leader = LeaderMonitor::install(&self.webview, self.host, leader);
        }
    }

    pub(super) fn place(&mut self, _window: &Window, bounds: Bounds<Pixels>, visible: bool) {
        // In full screen the page fills WebKit's window: sizing it here would
        // shrink it there. A call that hides it takes it out, as `conceal`
        // does; the last one that shows it is applied when WebKit is done.
        if self.in_full_screen() {
            if !visible {
                self.conceal();
            } else if self.wanted.replace(Some(bounds)).is_none() {
                use wry::WebViewExtMacOS as _;
                let (webview, host) = (std::rc::Rc::downgrade(&self.webview), self.host);
                let page = self.webview.webview();
                show_after_full_screen(page, self.wanted.clone(), move |bounds| {
                    if let Some(webview) = webview.upgrade() {
                        Self::attach(&webview, host);
                        let _ = webview.set_bounds(super::logical_rect(bounds));
                        let _ = webview.set_visible(true);
                    }
                });
            }
            self.placed = None;
            return;
        }
        if self.placed == Some((bounds, visible)) {
            return;
        }
        self.wanted.set(None);
        Self::attach(&self.webview, self.host);
        let _ = self.webview.set_bounds(super::logical_rect(bounds));
        let _ = self.webview.set_visible(visible);
        if !visible {
            give_keyboard_to(self.host);
        }
        self.placed = Some((bounds, visible));
    }

    pub(super) fn load_url(&self, url: &str) {
        let _ = self.webview.load_url(url);
    }

    pub(super) fn reload(&self) {
        let _ = self.webview.reload();
    }

    pub(super) fn evaluate(&self, script: &str) {
        let _ = self.webview.evaluate_script(script);
    }

    /// Run `script`; `done` gets its value as JSON (nothing if it never ran).
    pub(super) fn evaluate_with(&self, script: &str, done: impl Fn(String) + Send + 'static) {
        let _ = self.webview.evaluate_script_with_callback(script, done);
    }

    /// The page as WebKit draws it, as PNG bytes.
    pub(super) fn screenshot(&self, done: super::Shot) {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        use objc2_app_kit::NSImage;
        use objc2_foundation::NSError;
        use wry::WebViewExtMacOS as _;

        let done = std::cell::RefCell::new(Some(done));
        let block = block2::RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
            let Some(done) = done.borrow_mut().take() else {
                return;
            };
            // SAFETY: WebKit hands a live NSImage (or null) for the call.
            let tiff = unsafe { image.as_ref() }.and_then(|image| image.TIFFRepresentation());
            done(match tiff {
                Some(data) => super::png_from(&data.to_vec()),
                None => Err("WebKit gave no picture of the page".into()),
            });
        });
        let webview = self.webview.webview();
        // SAFETY: a nil configuration snapshots what the view shows; the
        // block is copied by WebKit and called once on the main thread.
        unsafe {
            let _: () = msg_send![
                &*webview,
                takeSnapshotWithConfiguration: std::ptr::null::<AnyObject>(),
                completionHandler: &*block
            ];
        }
    }

    /// Forget the profile's cookies, storage and caches.
    pub(super) fn clear_data(&self) {
        let _ = self.webview.clear_all_browsing_data();
    }

    /// Hide the view now; the next `place` shows it again.
    pub(super) fn conceal(&mut self) {
        self.wanted.set(None);
        if self.in_full_screen() {
            // Its placeholder would stay over whatever covers the page.
            use wry::WebViewExtMacOS as _;
            leave_full_screen(&*self.webview.webview());
        }
        let _ = self.webview.set_visible(false);
        give_keyboard_to(self.host);
        self.placed = None;
    }

    /// The page has the keyboard: a click in it made it the window's first
    /// responder.
    pub(super) fn has_keyboard(&self) -> bool {
        use wry::WebViewExtMacOS as _;
        let view = self.webview.webview();
        let Some(window) = view.window() else {
            return false;
        };
        page_is_responder(&view, &window)
    }
}

fn page_is_responder(view: &objc2_app_kit::NSView, window: &objc2_app_kit::NSWindow) -> bool {
    window.firstResponder().is_some_and(|responder| {
        responder
            .downcast_ref::<objc2_app_kit::NSView>()
            .is_some_and(|focused| std::ptr::eq(focused, view) || focused.isDescendantOf(view))
    })
}

/// An input method is composing in the page (it has marked text): the keys,
/// an unmodified leader included, are the input method's.
fn composing(window: &objc2_app_kit::NSWindow) -> bool {
    use objc2::runtime::NSObjectProtocol as _;
    window.firstResponder().is_some_and(|responder| {
        responder.respondsToSelector(objc2::sel!(hasMarkedText)) && {
            // SAFETY: the responder answers `hasMarkedText` (NSTextInputClient).
            let marked: bool = unsafe { objc2::msg_send![&*responder, hasMarkedText] };
            marked
        }
    })
}

/// AppKit's *local* monitor precedes WKWebView dispatch. It neither listens
/// outside this process nor needs Input Monitoring / Accessibility access.
struct LeaderMonitor(objc2::rc::Retained<objc2::runtime::AnyObject>);

impl LeaderMonitor {
    fn install(
        webview: &wry::WebView,
        host: NonNull<std::ffi::c_void>,
        leader: super::PaneLeaderSlot,
    ) -> Option<Self> {
        use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags as Flags};
        use wry::WebViewExtMacOS as _;
        let mtm = objc2::MainThreadMarker::new()?;
        let view = webview.webview();
        let block = block2::RcBlock::new(move |ptr: NonNull<NSEvent>| {
            // SAFETY: AppKit lends the event for this synchronous callback.
            let event = unsafe { ptr.as_ref() };
            // The binding as it is now; the borrow ends before any callback.
            let leader = leader.borrow().clone();
            if let Some(leader) = leader
                && let Some(window) = view.window()
                && window.isKeyWindow()
                && event
                    .window(mtm)
                    .as_deref()
                    .is_some_and(|w| std::ptr::eq(w, &*window))
                && !view.isHiddenOrHasHiddenAncestor()
                && page_is_responder(&view, &window)
                && leader.prefix.borrow().is_some()
            {
                let flags = event.modifierFlags();
                let modifiers = gpui_kit::Modifiers {
                    control: flags.contains(Flags::Control),
                    alt: flags.contains(Flags::Option),
                    shift: flags.contains(Flags::Shift),
                    platform: flags.contains(Flags::Command),
                    function: flags.contains(Flags::Function),
                };
                if let Some(chars) = event.charactersIgnoringModifiers()
                    && leader.pressed(
                        modifiers,
                        &chars.to_string(),
                        event.isARepeat(),
                        composing(&window),
                    )
                {
                    give_keyboard_to(host);
                    return std::ptr::null_mut();
                }
            }
            ptr.as_ptr()
        });
        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        }
        .map(Self)
    }
}

/// The page's editing shortcuts (⌘C, ⌘V…; `PageEdit`) while it has the
/// keyboard. GPUI's view answers ⌘ keys before the page does, by its own
/// focus, which a click in the page leaves on the composer (#1199); and the
/// app has no Edit menu to perform them.
///
/// So the page is handed the chord itself (`keyDown:`), which its `keydown`
/// handlers see, and the app never does. WebKit hands a key event the page
/// didn't use back through `[NSApp sendEvent:]` (WebViewImpl's
/// `doneWithKeyEvent`), the same event, which comes past this monitor again:
/// that marks the page didn't use it, so its edit is performed then. A page
/// that calls `preventDefault` gets nothing more. The edit only ever follows
/// the user's own chord: a page can't ask for one. WebKit answers key events
/// in order, and a chord it is handing back must not be handed to the page
/// again (WebKit would pass it up the responder chain, to GPUI), so every
/// unanswered chord is kept (`PendingEdits`), not just the last one.
///
/// WebKit tells a key the page didn't use by the command it makes (`noop:`
/// for a chord) reaching the end of the responder chain; GPUI's view, next
/// after the page, keeps every command, so the chord's goes past it
/// (`EditRelay`). A chord the page had when the app took the keyboard
/// (`give_keyboard_to`) is dropped when it comes back.
///
/// A chord handed back comes past every card's monitor, in an order AppKit
/// doesn't define: each looks at what the other cards keep (`EDIT_CARDS`)
/// and leaves another card's chord to that card's monitor.
struct EditMonitor {
    monitor: objc2::rc::Retained<objc2::runtime::AnyObject>,
    /// A click in the window outside the page: the keyboard moves on
    /// natively (to another card's page) without `give_keyboard_to`.
    clicks: objc2::rc::Retained<objc2::runtime::AnyObject>,
    relay: objc2::rc::Retained<EditRelay>,
    view: objc2::rc::Retained<wry::WryWebView>,
    /// Its entry in `EDIT_CARDS`.
    card: std::rc::Weak<KeptEdits>,
}

impl EditMonitor {
    fn install(webview: &wry::WebView, host: NonNull<std::ffi::c_void>) -> Option<Self> {
        use gentle_core::browser::{PageEdit, PageEditStep, page_edit};
        use objc2::Message as _;
        use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags as Flags};
        use wry::WebViewExtMacOS as _;
        let mtm = objc2::MainThreadMarker::new()?;
        let view = webview.webview();
        let pending: Kept = Default::default();
        let card = std::rc::Rc::downgrade(&pending);
        EDIT_CARDS.with_borrow_mut(|cards| cards.push(card.clone()));
        let relay = EditRelay::new(mtm, pending.clone(), host);
        let (page, link) = (view.clone(), relay.clone());
        let (clicked, kept) = (view.clone(), pending.clone());
        let taken = std::cell::Cell::new(KEYBOARD_TAKEN.get());
        let block = block2::RcBlock::new(move |ptr: NonNull<NSEvent>| {
            // SAFETY: AppKit lends the event for this synchronous callback.
            let event = unsafe { ptr.as_ref() };
            // The app took the keyboard since the last key: the chords the
            // page has are no longer the person's for it.
            let now_taken = KEYBOARD_TAKEN.get();
            if taken.replace(now_taken) != now_taken {
                pending.borrow_mut().lose_keyboard();
            }
            let flags = event.modifierFlags();
            let ready = view.window().is_some_and(|window| {
                event
                    .window(mtm)
                    .as_deref()
                    .is_some_and(|w| std::ptr::eq(w, &*window))
                    && !view.isHiddenOrHasHiddenAncestor()
                    && page_is_responder(&view, &window)
                    && !composing(&window)
            });
            let chord = event.charactersIgnoringModifiers().and_then(|chars| {
                page_edit(
                    &chars.to_string(),
                    flags.contains(Flags::Command),
                    flags.contains(Flags::Shift),
                    flags.contains(Flags::Control),
                    flags.contains(Flags::Option),
                )
            });
            let is_this = |kept: &objc2::rc::Retained<NSEvent>| std::ptr::eq(&**kept, event);
            let elsewhere = EDIT_CARDS.with_borrow(|cards| {
                cards.iter().filter_map(std::rc::Weak::upgrade).any(|card| {
                    !std::rc::Rc::ptr_eq(&card, &pending) && card.borrow().keeps(is_this)
                })
            });
            // The borrow ends here: handing the page the key may bring
            // events back into this monitor.
            let step = pending.borrow_mut().key(
                is_this,
                || event.retain(),
                std::time::Duration::from_secs_f64(event.timestamp()),
                chord,
                ready,
                elsewhere,
            );
            match step {
                PageEditStep::Pass => return ptr.as_ptr(),
                PageEditStep::Deliver(_) => {
                    link.follow(&view);
                    view.keyDown(event);
                }
                PageEditStep::Perform(edit) => {
                    let action = match edit {
                        PageEdit::Copy => objc2::sel!(copy:),
                        PageEdit::Cut => objc2::sel!(cut:),
                        PageEdit::Paste => objc2::sel!(paste:),
                        PageEdit::SelectAll => objc2::sel!(selectAll:),
                        PageEdit::Undo => objc2::sel!(undo:),
                        PageEdit::Redo => objc2::sel!(redo:),
                    };
                    // From the page up its responder chain: the page answers
                    // copy, cut, paste and select all; its window, undo and
                    // redo (WebKit keeps its undo steps there).
                    // SAFETY: on the main thread; `action` takes a sender.
                    unsafe { view.tryToPerform_with(action, None) };
                }
                PageEditStep::Discard => {}
            }
            // The app never gets the chord: GPUI would paste in the composer.
            std::ptr::null_mut()
        });
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        }?;
        let click = block2::RcBlock::new(move |ptr: NonNull<NSEvent>| {
            // SAFETY: AppKit lends the event for this synchronous callback.
            let event = unsafe { ptr.as_ref() };
            let outside = clicked.window().is_some_and(|window| {
                event
                    .window(mtm)
                    .as_deref()
                    .is_some_and(|w| std::ptr::eq(w, &*window))
                    && {
                        let at = clicked.convertPoint_fromView(event.locationInWindow(), None);
                        let bounds = clicked.bounds();
                        !(at.x >= bounds.origin.x
                            && at.y >= bounds.origin.y
                            && at.x < bounds.origin.x + bounds.size.width
                            && at.y < bounds.origin.y + bounds.size.height)
                    }
            });
            if outside {
                kept.borrow_mut().lose_keyboard();
            }
            ptr.as_ptr()
        });
        let clicks = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::LeftMouseDown
                    | NSEventMask::RightMouseDown
                    | NSEventMask::OtherMouseDown,
                &click,
            )
        };
        let Some(clicks) = clicks else {
            unsafe { NSEvent::removeMonitor(&monitor) };
            forget_card(&card);
            return None;
        };
        Some(Self {
            monitor,
            clicks,
            relay,
            view: page,
            card,
        })
    }
}

/// The chords handed to a page, kept (so their address isn't reused) until
/// WebKit answers them; shared by its monitor and relay.
type KeptEdits = std::cell::RefCell<
    gentle_core::browser::PendingEdits<objc2::rc::Retained<objc2_app_kit::NSEvent>>,
>;
type Kept = std::rc::Rc<KeptEdits>;

thread_local! {
    /// Every card's kept chords (main thread), so a card's monitor can tell
    /// a chord handed back to another card.
    static EDIT_CARDS: std::cell::RefCell<Vec<std::rc::Weak<KeptEdits>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Take `card` out of `EDIT_CARDS`, with any card that is gone: a card
/// whose monitor is removed can't take a chord another card leaves to it.
fn forget_card(card: &std::rc::Weak<KeptEdits>) {
    EDIT_CARDS.with_borrow_mut(|cards| {
        cards.retain(|other| !other.ptr_eq(card) && other.strong_count() > 0)
    });
}

struct EditRelayIvars {
    pending: Kept,
    /// GPUI's view.
    host: NonNull<std::ffi::c_void>,
}

objc2::define_class!(
    /// The page's next responder once it has been handed a chord: what the
    /// page passes up goes on to GPUI's view, except a waiting chord's
    /// `noop:`, which goes past it (`PendingEdits::command`).
    #[unsafe(super(objc2_app_kit::NSResponder))]
    #[thread_kind = objc2::MainThreadOnly]
    #[ivars = EditRelayIvars]
    struct EditRelay;

    impl EditRelay {
        #[unsafe(method(doCommandBySelector:))]
        fn do_command_by_selector(&self, command: objc2::runtime::Sel) {
            use objc2_app_kit::NSStandardKeyBindingResponding as _;
            use objc2::DefinedClass as _;
            // SAFETY: AppKit keeps the chain's responders alive while it
            // sends along it.
            let Some(next) = (unsafe { self.nextResponder() }) else {
                return;
            };
            let is_host = std::ptr::eq(
                objc2::rc::Retained::as_ptr(&next).cast(),
                self.ivars().host.as_ptr(),
            );
            // The command's name (a chord's is `noop:`), and the time on the
            // clock NSEvent's timestamps use.
            let name = command.name().to_str().unwrap_or_default();
            let now = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
            let past = self
                .ivars()
                .pending
                .borrow()
                .command(name, std::time::Duration::from_secs_f64(now));
            let to = if is_host && past {
                // SAFETY: as above.
                unsafe { next.nextResponder() }
            } else {
                Some(next)
            };
            if let Some(to) = to {
                // SAFETY: `command` is the one AppKit is sending.
                unsafe { to.doCommandBySelector(command) };
            }
        }
    }
);

impl EditRelay {
    fn new(
        mtm: objc2::MainThreadMarker,
        pending: Kept,
        host: NonNull<std::ffi::c_void>,
    ) -> objc2::rc::Retained<Self> {
        use objc2::MainThreadOnly as _;
        let this = Self::alloc(mtm).set_ivars(EditRelayIvars { pending, host });
        // SAFETY: NSResponder's plain initializer.
        unsafe { objc2::msg_send![super(this), init] }
    }

    /// Be `page`'s next responder, ahead of the one it has (AppKit gives
    /// a view its superview again when it moves).
    fn follow(&self, page: &objc2_app_kit::NSView) {
        // SAFETY: the monitor keeps the relay alive, and takes it out of the
        // chain when it goes; the page's next responder outlives it there.
        unsafe {
            let next = page.nextResponder();
            if next
                .as_deref()
                .is_some_and(|next| std::ptr::eq(next, &**self))
            {
                return;
            }
            self.setNextResponder(next.as_deref());
            page.setNextResponder(Some(self));
        }
    }

    /// Leave `page`'s responder chain, if it is in it.
    fn leave(&self, page: &objc2_app_kit::NSView) {
        // SAFETY: on the main thread; the relay's next responder is the
        // page's own.
        unsafe {
            if page
                .nextResponder()
                .is_some_and(|next| std::ptr::eq(&*next, &**self))
            {
                page.setNextResponder(self.nextResponder().as_deref());
            }
        }
    }
}

impl Drop for EditMonitor {
    fn drop(&mut self) {
        unsafe { objc2_app_kit::NSEvent::removeMonitor(&self.monitor) };
        unsafe { objc2_app_kit::NSEvent::removeMonitor(&self.clicks) };
        forget_card(&self.card);
        self.relay.leave(&self.view);
    }
}

impl Drop for LeaderMonitor {
    fn drop(&mut self) {
        unsafe { objc2_app_kit::NSEvent::removeMonitor(&self.0) };
    }
}

impl Drop for NativeView {
    fn drop(&mut self) {
        // A page that had the keyboard would take it with it: keys would go
        // nowhere until the window is recreated.
        give_keyboard_to(self.host);
        self.wanted.set(None);
        use wry::WebViewExtMacOS as _;
        let page = self.webview.webview();
        if full_screen_state(&*page) != 0 {
            // Dropped now, the page would leave its placeholder in the app's
            // window for good: nothing else removes it. So it leaves full
            // screen first, and goes once WebKit is done (dropped while
            // WebKit is still leaving, the app aborts inside WebKit).
            leave_full_screen(&*page);
            let webview = self.webview.clone();
            after_full_screen(page, move || drop(webview));
        }
    }
}

/// Show the page at the last of `wanted` once WebKit is done with it, unless
/// that was withdrawn meanwhile (the page was hidden, or dropped).
fn show_after_full_screen<T: objc2::Message + 'static>(
    page: objc2::rc::Retained<T>,
    wanted: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    show: impl FnOnce(Bounds<Pixels>) + 'static,
) {
    after_full_screen(page, move || {
        if let Some(bounds) = wanted.take() {
            show(bounds);
        }
    });
}

/// `WKFullscreenState`: 0 while the page is in the app's window, anything
/// else while WebKit has it. Always 0 before macOS 13, which can't tell.
fn full_screen_state<T: objc2::Message>(page: &T) -> isize {
    use objc2::{msg_send, sel};
    // SAFETY: `page` is a live WKWebView, asked on the main thread.
    unsafe {
        let known: bool = msg_send![page, respondsToSelector: sel!(fullscreenState)];
        if known {
            msg_send![page, fullscreenState]
        } else {
            0
        }
    }
}

/// Ask WebKit to take `page` out of full screen (its picture in picture
/// closes too). The placeholder goes; the page ends up in no window.
fn leave_full_screen<T: objc2::Message>(page: &T) {
    // SAFETY: `page` is a live WKWebView (macOS 13 or later, as it is in
    // full screen); the completion handler may be nil.
    unsafe {
        let _: () = objc2::msg_send![
            page,
            closeAllMediaPresentationsWithCompletionHandler: None::<&block2::Block<dyn Fn()>>
        ];
    }
}

/// Run `then` once WebKit is done taking `page` out of full screen: asked
/// ten times a second, for as long as that takes.
fn after_full_screen<T: objc2::Message + 'static>(
    page: objc2::rc::Retained<T>,
    then: impl FnOnce() + 'static,
) {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    let then = std::cell::RefCell::new(Some(then));
    let check = block2::RcBlock::new(move |timer: *mut AnyObject| {
        if full_screen_state(&*page) != 0 {
            return;
        }
        // SAFETY: the timer that is calling this block.
        unsafe {
            let _: () = msg_send![&*timer, invalidate];
        }
        if let Some(then) = then.borrow_mut().take() {
            then();
        }
    });
    // SAFETY: the main run loop keeps the timer, and the timer the block,
    // until it is invalidated.
    unsafe {
        let _: *mut AnyObject = msg_send![
            class!(NSTimer),
            scheduledTimerWithTimeInterval: 0.1f64,
            repeats: true,
            block: &*check
        ];
    }
}

thread_local! {
    /// How many times `give_keyboard_to` took the keyboard (main thread).
    static KEYBOARD_TAKEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Make GPUI's view (`ns_view`) the window's first responder again. AppKit
/// sends keys to the first responder; a click in a web page makes the page
/// it, and GPUI's view never asks for it back on its own clicks, so typing
/// in the app would stop working.
fn give_keyboard_to(ns_view: NonNull<std::ffi::c_void>) {
    // SAFETY: GPUI's content view lives as long as its window.
    let view: &objc2_app_kit::NSView = unsafe { ns_view.cast().as_ref() };
    let Some(window) = view.window() else { return };
    let current = window.firstResponder();
    let is_view = current
        .as_deref()
        .is_some_and(|responder| std::ptr::eq(responder, &**view));
    if !is_view {
        KEYBOARD_TAKEN.set(KEYBOARD_TAKEN.get() + 1);
        window.makeFirstResponder(Some(view));
    }
}

/// A click reached GPUI (so not a web page): GPUI's view gets the keyboard.
pub(super) fn reclaim_keyboard(window: &Window) {
    if let Ok(RawWindowHandle::AppKit(handle)) =
        HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
    {
        give_keyboard_to(handle.ns_view);
    }
}

/// Round the native view's own layer: GPUI's rounding doesn't clip a native
/// view, which would otherwise show square corners inside the card.
fn round_corners(webview: &wry::WebView) {
    use wry::WebViewExtMacOS as _;
    let view = webview.webview();
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setCornerRadius(crate::shared::floating::BODY_RADIUS as f64);
        layer.setMasksToBounds(true);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject};
    use objc2::{AllocAnyThread as _, DefinedClass as _, class, define_class, msg_send};

    use gpui_kit::{Bounds, Pixels, point, px, size};

    use super::{after_full_screen, show_after_full_screen};

    define_class!(
        /// Stands for a web view: answers `fullscreenState` with what the
        /// test sets.
        #[unsafe(super(NSObject))]
        #[ivars = Cell<isize>]
        struct Page;

        impl Page {
            #[unsafe(method(fullscreenState))]
            fn full_screen_state(&self) -> isize {
                self.ivars().get()
            }
        }
    );

    /// Let this thread's run loop (and the timers on it) run for a while.
    fn run_for(seconds: f64) {
        // SAFETY: plain Foundation calls on the calling thread's run loop.
        unsafe {
            let run_loop: Retained<AnyObject> = msg_send![class!(NSRunLoop), currentRunLoop];
            let until: Retained<AnyObject> =
                msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
            let _: () = msg_send![&*run_loop, runUntilDate: &*until];
        }
    }

    /// Hidden and shown again at once, a page is asked to show while WebKit
    /// is still taking it out of full screen: it shows where it was last
    /// asked once WebKit is done, with no further layout, unless it was
    /// hidden again meanwhile.
    #[test]
    fn a_page_shown_during_the_exit_shows_once_webkit_is_done() {
        let at = |x: f32| Bounds::new(point(px(x), px(0.)), size(px(400.), px(300.)));
        let run = |last: Option<Bounds<Pixels>>| {
            let page = Page::alloc().set_ivars(Cell::new(3));
            // SAFETY: NSObject's plain initializer.
            let page: Retained<Page> = unsafe { msg_send![super(page), init] };
            let (wanted, shown) = (Rc::new(Cell::new(Some(at(1.)))), Rc::new(Cell::new(None)));
            let seen = shown.clone();
            show_after_full_screen(page.clone(), wanted.clone(), move |b| seen.set(Some(b)));
            run_for(0.3);
            assert_eq!(shown.get(), None, "WebKit still has the page");
            wanted.set(last);
            page.ivars().set(0);
            run_for(0.3);
            shown.get()
        };
        assert_eq!(run(Some(at(2.))), Some(at(2.)));
        assert_eq!(run(None), None);
    }

    /// A page dropped in full screen is kept while WebKit has it, however
    /// long that takes (past fifty checks, where it used to be given up),
    /// and goes once, when WebKit is done: dropped sooner, the app aborts
    /// inside WebKit.
    #[test]
    fn a_page_goes_only_once_webkit_is_done_with_it() {
        const EXITING: isize = 3;
        let page: Retained<Page> = {
            let page = Page::alloc().set_ivars(Cell::new(EXITING));
            // SAFETY: NSObject's plain initializer.
            unsafe { msg_send![super(page), init] }
        };
        let gone = Rc::new(Cell::new(0));
        let count = gone.clone();
        after_full_screen(page.clone(), move || count.set(count.get() + 1));

        run_for(5.3);
        assert_eq!(gone.get(), 0, "WebKit still has the page");

        page.ivars().set(0);
        run_for(0.3);
        assert_eq!(gone.get(), 1, "WebKit is done: the page goes");

        run_for(0.3);
        assert_eq!(gone.get(), 1, "and only once");
    }
}
