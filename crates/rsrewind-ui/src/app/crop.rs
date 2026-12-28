use super::{App, ClipboardCopy, ExportKind, Message, Task, export};
use crate::thumb::Bgra;
use rsrewind_core::{BgraFrame, SourceId};
use rsrewind_query::PixelRegion;

#[derive(Clone)]
pub(super) struct Scope {
    pub frame: export::Frame,
    pub device: String,
    original: (u32, u32),
    region: PixelRegion,
}

impl Scope {
    pub(super) fn admits(&self, source: Option<SourceId>, device: Option<&str>) -> bool {
        self.frame.source == source && device == Some(self.device.as_str())
    }
}

pub(super) struct ScopedPictures<P> {
    pub media: P,
    pub crop: Option<Scope>,
}

impl<P: export::Pictures> export::Pictures for ScopedPictures<P> {
    fn load(&self, frame: &export::Frame) -> Result<Bgra, String> {
        let Some(scope) = &self.crop else {
            return self.media.load(frame);
        };
        if frame.source != scope.frame.source {
            return Err("Region clips require one display. Adjust the selection.".into());
        }
        let decoded = self.media.load(frame)?;
        if (decoded.width, decoded.height) != scope.original {
            return Err("The display resolution changed. Select a shorter clip.".into());
        }
        let original = BgraFrame {
            width: decoded.width,
            height: decoded.height,
            stride: decoded.width * 4,
            pixels: decoded.pixels,
        };
        let mut pixels = scope.region.rgba(&original).map_err(|e| e.to_string())?;
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Ok(Bgra {
            width: scope.region.width,
            height: scope.region.height,
            pixels,
        })
    }
}

impl App {
    pub(super) fn export_region(&mut self, kind: ExportKind) -> Task<Message> {
        let Some(viewer) = self
            .viewer
            .as_ref()
            .filter(|v| v.cropping && v.full.is_some())
        else {
            return Task::none();
        };
        let (Some(detail), Some(region)) = (&viewer.detail, viewer.region) else {
            return Task::none();
        };
        let Some(device) = detail.monitor.clone() else {
            self.export_note = Some("This frame has no display identity.".into());
            return Task::none();
        };
        let scope = Scope {
            frame: export::Frame {
                source: viewer.frame.0,
                media_path: detail.media_path.clone(),
                at: viewer.at,
            },
            device,
            original: (detail.width, detail.height),
            region,
        };
        self.export_scoped(
            kind,
            (kind == ExportKind::CopyImage).then(ClipboardCopy::begin),
            Some(scope),
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsrewind_core::Timestamp;

    type Fallible = Result<(), Box<dyn std::error::Error>>;
    const OUTSIDE: [u8; 4] = [255, 0, 255, 255];
    const COLORS: [[u8; 4]; 2] = [[200, 60, 11, 255], [14, 90, 220, 255]];

    fn scope() -> Scope {
        Scope {
            frame: frame(0),
            device: "synthetic-external-full-id".into(),
            original: (7, 7),
            region: PixelRegion {
                x: 3,
                y: 2,
                width: 2,
                height: 4,
            },
        }
    }

    fn frame(index: usize) -> export::Frame {
        export::Frame {
            source: None,
            media_path: index.to_string(),
            at: Timestamp(index as i64 * 10_000),
        }
    }

    struct Fixture {
        resized_second_frame: bool,
    }

    impl export::Pictures for Fixture {
        fn load(&self, frame: &export::Frame) -> Result<Bgra, String> {
            let index: usize = frame.media_path.parse().map_err(|_| "bad fixture index")?;
            let width = if index == 1 && self.resized_second_frame {
                8
            } else {
                7
            };
            let height = 7;
            let pixels = (0..height)
                .flat_map(|y| {
                    (0..width).flat_map(move |x| {
                        let [r, g, b, a] = if (3..5).contains(&x) && (2..6).contains(&y) {
                            COLORS[index]
                        } else {
                            OUTSIDE
                        };
                        [b, g, r, a]
                    })
                })
                .collect();
            Ok(Bgra {
                width,
                height,
                pixels,
            })
        }
    }

    #[test]
    fn cropped_gif_contains_only_the_selected_pixels_in_each_frame() -> Fallible {
        let pictures = ScopedPictures {
            media: Fixture {
                resized_second_frame: false,
            },
            crop: Some(scope()),
        };
        let directory = tempfile::tempdir()?;
        let path = export::clip(
            &pictures,
            &[frame(0), frame(1)],
            export::ClipFormat::Gif,
            32,
            directory.path(),
            None,
            &export::Progress::default(),
        )?;
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options.read_info(std::fs::File::open(path)?)?;
        assert_eq!((decoder.width(), decoder.height()), (2, 4));
        for color in COLORS {
            let image = decoder.read_next_frame()?.ok_or("missing cropped frame")?;
            assert_eq!((image.width, image.height), (2, 4));
            assert_eq!(image.buffer.as_ref(), color.repeat(8).as_slice());
            assert!(!image.buffer.as_chunks::<4>().0.contains(&OUTSIDE));
        }
        assert!(decoder.read_next_frame()?.is_none());
        Ok(())
    }

    #[test]
    fn crop_identity_includes_source_and_exact_device() {
        let scope = scope();
        assert!(scope.admits(None, Some(&scope.device)));
        assert!(!scope.admits(None, Some("synthetic-external")));
        assert!(!scope.admits(None, None));
        assert!(!scope.admits(Some(SourceId::from_bytes([1; 16])), Some(&scope.device)));
    }

    #[test]
    fn resolution_change_refuses_clip_and_discards_partial_file() -> Fallible {
        let pictures = ScopedPictures {
            media: Fixture {
                resized_second_frame: true,
            },
            crop: Some(scope()),
        };
        let directory = tempfile::tempdir()?;
        let result = export::clip(
            &pictures,
            &[frame(0), frame(1)],
            export::ClipFormat::Gif,
            32,
            directory.path(),
            None,
            &export::Progress::default(),
        );
        assert!(matches!(result, Err(error) if error.contains("resolution changed")));
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);
        Ok(())
    }
}
