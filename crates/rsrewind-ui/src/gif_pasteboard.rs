//! AppKit's native GIF representation. Build the item before changing clipboard ownership.
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem};
use objc2_foundation::{NSArray, NSData, NSString};

const GIF_TYPE: &str = "com.compuserve.gif";
pub(crate) const CHANGED: &str =
    "The clipboard changed while copying. Press the copy shortcut again to replace it.";

fn item(bytes: &[u8]) -> Result<Retained<NSPasteboardItem>, &'static str> {
    let item = NSPasteboardItem::new();
    let kind = NSString::from_str(GIF_TYPE);
    if item.setData_forType(&NSData::with_bytes(bytes), &kind) {
        Ok(item)
    } else {
        Err("AppKit could not prepare the animated GIF.")
    }
}

pub(crate) fn revision() -> isize {
    NSPasteboard::generalPasteboard().changeCount()
}

pub(crate) fn copy(bytes: &[u8], revision: isize) -> Result<(), &'static str> {
    write(&NSPasteboard::generalPasteboard(), bytes, revision)
}

fn write(board: &NSPasteboard, bytes: &[u8], revision: isize) -> Result<(), &'static str> {
    let items = NSArray::from_retained_slice(&[ProtocolObject::from_retained(item(bytes)?)]);
    // Check after preparing the item, immediately before claiming the pasteboard.
    if board.changeCount() != revision {
        return Err(CHANGED);
    }
    board.clearContents();
    if board.writeObjects(&items) {
        Ok(())
    } else {
        Err("AppKit could not write the animated GIF to the clipboard.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_round_trips_through_a_private_pasteboard() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut bytes = Vec::new();
        let mut gif = gif::Encoder::new(&mut bytes, 1, 1, &[0, 0, 0, 255, 255, 255])?;
        gif.write_frame(&gif::Frame::from_indexed_pixels(1, 1, [0], None))?;
        gif.write_frame(&gif::Frame::from_indexed_pixels(1, 1, [1], None))?;
        gif.into_inner()?;

        let board = NSPasteboard::pasteboardWithUniqueName();
        write(&board, &bytes, board.changeCount())?;
        let items = board.pasteboardItems().ok_or("missing pasteboard items")?;
        let payload = items
            .firstObject()
            .and_then(|item| item.dataForType(&NSString::from_str("com.compuserve.gif")));
        board.clearContents();
        assert_eq!(items.count(), 1);
        assert_eq!(
            payload.ok_or("missing native GIF representation")?.to_vec(),
            bytes
        );
        Ok(())
    }

    #[test]
    fn a_delayed_gif_write_preserves_newer_pasteboard_contents()
    -> Result<(), Box<dyn std::error::Error>> {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let revision = board.changeCount();
        board.clearContents();
        let text_type = NSString::from_str("public.utf8-plain-text");
        let newer = NSString::from_str("newer synthetic text");
        assert!(board.setString_forType(&newer, &text_type));
        assert_eq!(write(&board, b"GIF89a", revision), Err(CHANGED));
        let current = board.stringForType(&text_type);
        board.clearContents();
        assert_eq!(
            current.ok_or("the newer text was erased")?.to_string(),
            newer.to_string()
        );
        Ok(())
    }
}
