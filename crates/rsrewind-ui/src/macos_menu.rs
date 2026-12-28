//! Add Settings to winit's existing application menu. All AppKit operations stay on its thread.

use iced::futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use objc2::runtime::AnyObject;
use objc2::{ClassType, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenuItem};
use objc2_foundation::{MainThreadMarker, NSObject, ns_string};

const SETTINGS_TAG: isize = 1_967_324;

define_class!(
    // SAFETY: NSObject has no additional subclass invariants and this class uses ARC.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "RSRewindSettingsMenuAction"]
    #[ivars = UnboundedSender<()>]
    struct SettingsAction;

    impl SettingsAction {
        #[unsafe(method(rsrewindOpenSettings:))]
        fn open_settings(&self, _sender: &AnyObject) {
            let _ = self.ivars().unbounded_send(());
        }
    }
);

/// Install after winit has created its menu. The app maps the resulting stream to Preferences.
pub(crate) fn install() -> Option<UnboundedReceiver<()>> {
    let mtm = MainThreadMarker::new()?;
    let app = NSApplication::sharedApplication(mtm);
    let menu = app.mainMenu()?.itemAtIndex(0)?.submenu()?;
    if menu.itemWithTag(SETTINGS_TAG).is_some() {
        return None;
    }

    let (send, receive) = unbounded();
    let target = mtm.alloc::<SettingsAction>().set_ivars(send);
    // SAFETY: NSObject's default init is valid for this subclass with its ivars initialized.
    let target: objc2::rc::Retained<SettingsAction> = unsafe { msg_send![super(target), init] };
    // SAFETY: The selector takes one sender object and is implemented by the explicit target.
    // The item retains its represented object, keeping AppKit's weak action target valid.
    let item = unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            ns_string!("Settings…"),
            Some(sel!(rsrewindOpenSettings:)),
            ns_string!(","),
        );
        let target = target.as_super().as_super();
        item.setRepresentedObject(Some(target));
        item.setTarget(Some(target));
        item
    };
    item.setTag(SETTINGS_TAG);
    item.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
    menu.insertItem_atIndex(&item, 1);
    Some(receive)
}
