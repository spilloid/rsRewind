# Replay screen history with tuldMi

For paired replay on macOS 15.4 or newer, use the Intel Mac previews `intel-preview-0.3.0-20261228` (rsRewind) and `intel-preview-0.9.0-20261228` (tuldMi). Use a separate test account and harmless data. Keep a copy of both original apps and preserve the working libraries.

The macOS preview optionally reads local transcripts from a compatible tuldMi build. Install the marked app bundles in Applications or your account's Applications folder. Enable **Show my conversations in rsRewind** in tuldMi under **Settings → Privacy & data → Local replay**, then choose **Connect tuldMi** in the rsRewind Conversation panel.

Use **All**, **Screen text** or **Conversations** beside search. Choose a conversation result or turn to jump the display lanes to its timestamp. Nearby turns highlight when you scrub the screen timeline. **Open in tuldMi** takes the selected event to its own player. In tuldMi, expand a speech event and use **Show in rsRewind** beside a turn. Cueing a timestamp does not start recording or play audio.

The panel formats the conversation timestamp with the computer's local UTC offset. Phone imports may have no connection to the recorded workstation. For two known clocks that disagree, enter a temporary alignment offset in milliseconds. A positive offset moves the screen cue later. **Reset** removes the adjustment.

The local pipe is independent of both MCP servers. It carries only a bounded set of text turns, with no raw audio. The viewer holds linked transcript data in memory. rsRewind MCP has no tuldMi transcript tool. Screen recorders can save visible transcripts as pixels, and OCR or image sharing can expose that text through screen history. Pause capture before displaying sensitive turns. **Disconnect tuldMi** clears it. Turning off the permission in tuldMi blocks subsequent reads. If tuldMi stops responding, the displayed results expire. Both apps keep their own retention policy.

For a missing or incompatible installation, install a compatible tuldMi preview. An older MCP helper is for AI assistants and cannot supply this panel. If the library is locked, reopen tuldMi and follow the macOS Keychain prompt if one appears. If an event has no audio available, its text can still appear.

## Which builds work together?

| Installation | What works |
| --- | --- |
| Published rsRewind 0.2.4 or tuldMi 0.8.0 and earlier | Use each independently. The older assistant helper cannot answer local replay requests. |
| rsRewind 0.3.0 and tuldMi 0.9.0 Intel previews with the v1 resource markers | Local replay after consent. Enable **Open history in rsRewind** in tuldMi to prefer it from the menu bar. **Open tuldMi** always opens the standalone timeline. |
| Other desktop systems, one missing app or an incompatible pair | Use screen history and speech independently. Assistant access always follows each server's own permissions. |

Local access allows other processes under your login to ask tuldMi for text, including remote speakers and phone imports. The marker identifies the protocol generation. It does not authenticate a software publisher. To end access, turn off local replay in tuldMi. Disconnect in rsRewind to clear the panel immediately. Cached turns have an eight-second lease if refresh fails.

## Find a missing screen

- **Sources** counts computers. Each display with saved observations has a lane under the large preview. The bright card sets which display you see above it.
- Check the **Observed** time. **Recording** reports recorder health. **Browsing** holds your position as history changes. **Latest** or **Back to live** queries fresh bounds and follows the selected lane. A paused or excluded screen may have no evidence at a turn.
- Open **Settings → Displays → Identify displays** for saved geometry, full device name and last activity. New Mac recordings use left-to-right display order. Older Mac stores may have flattened coordinates. Use labels and order overrides to orient them. Inclusion changes future capture after recorder restart. A new connection, scaling change or display swap can leave a gap while the recorder refreshes its privacy map.
- Check **Text recognition** independently of capture. The optional Intel bridge manages its own PP-OCRv4 model. A saved transition alone does not establish that the bridge is still running. With that route, native OCR can be off. Whisper Base and Small are speech choices in tuldMi.

## Share the smallest useful piece

Choose **Copy region** on a saved frame, drag around the dialog and check the bright rectangle. Enter copies and Escape cancels. For **Region GIF**, pick observations on the same display and keep the source dimensions constant. At ten-second sampling, the GIF can show only recorded changes. Check the selected display and scope before exporting. **Copy note context** previews the references, including the selected event when available. It adds no transcript or screenshot. The clipboard and files you export are outside both apps' retention controls.

## Repeat the synthetic support call

Use adjacent rsRewind and tuldMi source directories in a disposable Linux login with a temporary, unlocked keyring. Use the projects' normal build prerequisites. The fixture intentionally enables access inside disposable stores. Never point the test at an existing library.

```sh
# From the rsRewind checkout
cargo build --locked -p rsrewind-cli
cargo build --locked -p rsrewind-query --example synth_history
(cd ../tuldMi && cargo build --locked -p tuldmi --no-default-features)
python3 scripts/prove-replay.py /tmp/new-replay-report
```

The destination must be new. The script creates fresh histories, calls both local stdio servers, checks the pause and both permission restrictions, and saves two cropped WebPs and a protocol report. Payload sizes include the JSON line terminator. Timings cover each tool exchange after initialization. Event IDs are unique to each run. In the interactive demo, the three scripted transcript IDs differ from the UUIDs in this test. The example moment references use visual state IDs, so pause and resume markers do not change them.

To reproduce the storage comparison, run `cargo test --locked -p rsrewind-cli --test storage_comparison -- --nocapture`. It prints media and database-plus-WAL bytes separately. The small generated screens keep the test repeatable. They do not predict retention on a particular desktop.
