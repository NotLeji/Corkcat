// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Safe live file reload watcher for externally re-rendered media.
//!
//! Polls watched media paths on a lightweight background thread and emits
//! [`WatchEvent::FileReady`] only after `(mtime, byte_size)` has remained
//! unchanged for the stability window (default 1.0 s), preventing mid-write
//! FFmpeg probes. Reloading updates clip media in place while preserving all
//! timeline review markers.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use concat_doc::commands::{self, Command as DocCommand};
use concat_doc::model::{Content, Entry, ItemId, Media, MediaId, Model};
use concat_doc::{Document, Origin, Tick, TickDur};

use crate::Session;

/// Default polling interval for watched media files.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Default write-stability window before firing [`WatchEvent::FileReady`].
pub const DEFAULT_STABILITY_WINDOW: Duration = Duration::from_millis(1000);

/// Event emitted by [`MediaWatcher`] once a modified file has stabilized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchEvent {
    /// The watched media file changed and remained stable across the stability window.
    FileReady {
        /// The project bin media id corresponding to the file.
        media_id: MediaId,
        /// The path on disk that finished writing.
        path: PathBuf,
    },
}

/// Summary of an in-place media reload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReloadOutcome {
    /// Whether the probed media duration changed from the previous bin record.
    pub duration_changed: bool,
    /// Total number of review markers preserved across all sequences.
    pub markers_preserved: usize,
}

struct WatchedEntry {
    media_id: MediaId,
    path: PathBuf,
    last_mtime: Option<SystemTime>,
    last_size: Option<u64>,
    pending_since: Option<Instant>,
    missing_logged: bool,
}

/// Background polling watcher that detects completed external re-renders.
pub struct MediaWatcher {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MediaWatcher {
    /// Starts watching `targets` with default poll (500 ms) and stability (1000 ms) intervals.
    pub fn start<F>(targets: Vec<(MediaId, PathBuf)>, on_event: F) -> Self
    where
        F: FnMut(WatchEvent) + Send + 'static,
    {
        Self::start_with_intervals(
            targets,
            DEFAULT_POLL_INTERVAL,
            DEFAULT_STABILITY_WINDOW,
            on_event,
        )
    }

    /// Starts watching `targets` with explicit poll and stability durations (useful in tests).
    pub fn start_with_intervals<F>(
        targets: Vec<(MediaId, PathBuf)>,
        poll: Duration,
        stability: Duration,
        mut on_event: F,
    ) -> Self
    where
        F: FnMut(WatchEvent) + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let mut entries: Vec<WatchedEntry> = targets
            .into_iter()
            .map(|(media_id, path)| {
                let (last_mtime, last_size) = match std::fs::metadata(&path) {
                    Ok(meta) => (meta.modified().ok(), Some(meta.len())),
                    Err(_) => (None, None),
                };
                WatchedEntry {
                    media_id,
                    path,
                    last_mtime,
                    last_size,
                    pending_since: None,
                    missing_logged: false,
                }
            })
            .collect();

        let handle = thread::Builder::new()
            .name("concat-media-watch".to_owned())
            .spawn(move || {
                while !stop_flag.load(Ordering::Relaxed) {
                    thread::sleep(poll);
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let now = Instant::now();
                    for entry in &mut entries {
                        match std::fs::metadata(&entry.path) {
                            Ok(meta) => {
                                entry.missing_logged = false;
                                let mtime = meta.modified().ok();
                                let size = Some(meta.len());
                                if mtime != entry.last_mtime || size != entry.last_size {
                                    entry.last_mtime = mtime;
                                    entry.last_size = size;
                                    entry.pending_since = Some(now);
                                } else if let Some(since) = entry.pending_since
                                    && now.duration_since(since) >= stability
                                {
                                    entry.pending_since = None;
                                    log::info!(
                                        "reload: file stabilized ({})",
                                        entry.path.display()
                                    );
                                    on_event(WatchEvent::FileReady {
                                        media_id: entry.media_id,
                                        path: entry.path.clone(),
                                    });
                                }
                            }
                            Err(err) => {
                                if !entry.missing_logged {
                                    log::warn!(
                                        "reload: watched file missing ({}): {err}",
                                        entry.path.display()
                                    );
                                    entry.missing_logged = true;
                                }
                                entry.pending_since = None;
                            }
                        }
                    }
                }
            })
            .ok();

        MediaWatcher { stop, handle }
    }

    /// Stops the background polling thread and waits for it to exit.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MediaWatcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn count_markers(doc: &Document<Model>) -> usize {
    doc.sequences
        .iter()
        .map(|(_, seq)| seq.markers.iter().filter_map(Entry::known).count())
        .sum()
}

fn clips_using_media(doc: &Document<Model>, media_id: MediaId) -> Vec<ItemId> {
    doc.items
        .iter()
        .filter_map(|(id, item)| match &item.content {
            Content::Media(cut) if cut.media == media_id => Some(id),
            _ => None,
        })
        .collect()
}

/// Pure document-level helper applying a freshly probed [`Media`] record to all
/// clips referencing `media_id` while preserving all sequence review markers.
pub fn apply_reloaded_probe(
    doc: &Document<Model>,
    media_id: MediaId,
    probed: &Media,
) -> Result<(Document<Model>, ReloadOutcome), String> {
    let old_len = doc.media.get(media_id).and_then(|m| m.length);
    let duration_changed = old_len != probed.length;
    let clips = clips_using_media(doc, media_id);

    let mut current = doc.clone();
    for clip in clips {
        let cmd = DocCommand::ReplaceClipMedia {
            item: clip,
            file: probed.clone(),
            enhanced: false,
            copy_start: TickDur::ZERO,
            source_start: Some(Tick::ZERO),
        };
        let outcome = commands::run(&current, &cmd, Origin(0)).map_err(|e| e.to_string())?;
        if let Some(commit) = outcome.commit {
            current = commit.document().clone();
        }
    }

    let markers_preserved = count_markers(&current);
    Ok((
        current,
        ReloadOutcome {
            duration_changed,
            markers_preserved,
        },
    ))
}

/// Re-probes `path` and replaces all clips referencing `media_id` in `session`
/// in place without removing any review markers.
pub fn reload_media_in_place(
    session: &mut Session,
    media_id: MediaId,
    path: &Path,
) -> Result<ReloadOutcome, String> {
    let path_str = path
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 media path: {}", path.display()))?;
    let probed = crate::media::probe(path_str)?.to_new_media();
    let doc = session.document();
    let old_len = doc.media.get(media_id).and_then(|m| m.length);
    let duration_changed = old_len != probed.length;
    let clips = clips_using_media(&doc, media_id);

    for clip in clips {
        session.apply(&DocCommand::ReplaceClipMedia {
            item: clip,
            file: probed.clone(),
            enhanced: false,
            copy_start: TickDur::ZERO,
            source_start: Some(Tick::ZERO),
        })?;
    }

    let markers_preserved = count_markers(&session.document());
    log::info!(
        "reload: reloaded {} (duration_changed={}, markers_preserved={})",
        path.display(),
        duration_changed,
        markers_preserved
    );
    Ok(ReloadOutcome {
        duration_changed,
        markers_preserved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::mpsc;

    use concat_doc::model::{
        Frame, Lane, Marker, MarkerId, MediaKind, ReviewTag, Sequence, SequenceId,
    };
    use concat_doc::{OrderKey, TICKS_PER_SECOND, TickLen};

    #[test]
    fn watcher_waits_for_write_stability_before_firing() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("render.mp4");
        std::fs::write(&file, b"initial").unwrap();

        let (tx, rx) = mpsc::channel();
        let id: MediaId = concat_doc::commands::placeholder();
        let watcher = MediaWatcher::start_with_intervals(
            vec![(id, file.clone())],
            Duration::from_millis(40),
            Duration::from_millis(160),
            move |ev| {
                let _ = tx.send(ev);
            },
        );

        std::thread::sleep(Duration::from_millis(60));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b"chunk1")
            .unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert!(rx.try_recv().is_err(), "fired before write stabilized");

        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b"chunk2")
            .unwrap();
        let ev = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected FileReady after stability");
        match ev {
            WatchEvent::FileReady { path, .. } => assert_eq!(path, file),
        }
        watcher.stop();
    }

    #[test]
    fn reload_preserves_markers_when_clip_shortens() {
        let doc = Document::<Model>::new();
        let mut draft = doc.begin("seed review timeline", Origin(0));
        let seq_id: SequenceId = draft.mint().unwrap();
        let lane_id = draft.mint().unwrap();
        let m1: MarkerId = draft.mint().unwrap();
        let m2: MarkerId = draft.mint().unwrap();

        let mut seq = Sequence::new("Review", Frame::hd());
        seq.markers.push(Entry::Known(Marker {
            id: m1,
            at: Tick::new(2 * TICKS_PER_SECOND),
            len: TickDur::ZERO,
            name: "Early note".into(),
            color: None,
            tag: Some(ReviewTag::Timing),
            resolved: false,
            annotations: vec![],
            residual: Default::default(),
        }));
        seq.markers.push(Entry::Known(Marker {
            id: m2,
            at: Tick::new(9 * TICKS_PER_SECOND),
            len: TickDur::ZERO,
            name: "Late note".into(),
            color: None,
            tag: Some(ReviewTag::Visual),
            resolved: false,
            annotations: vec![],
            residual: Default::default(),
        }));

        draft.sequences.insert(seq_id, seq).unwrap();
        draft
            .lanes
            .insert(lane_id, Lane::new(seq_id, OrderKey::middle()))
            .unwrap();
        draft.view.showing = Some(seq_id);
        draft.view.tabs.push(seq_id);
        let doc = draft.commit().expect("seed").document().clone();

        let initial_media = Media {
            path: "/tmp/render.mp4".into(),
            name: "render.mp4".into(),
            kind: MediaKind::Video,
            length: Some(TickLen::try_from(10 * TICKS_PER_SECOND).unwrap()),
            ..Media::default()
        };
        let add_media = commands::run(
            &doc,
            &DocCommand::AddMedia {
                media: initial_media.clone(),
            },
            Origin(0),
        )
        .expect("add media");
        let media_id = add_media
            .applied
            .created
            .unwrap()
            .typed::<MediaId>()
            .unwrap();
        let doc = add_media.commit.unwrap().document().clone();

        let add_clip = commands::run(
            &doc,
            &DocCommand::AddClipAtFirstFree {
                media: media_id,
                start: Tick::ZERO,
            },
            Origin(0),
        )
        .expect("add clip");
        let doc = add_clip.commit.unwrap().document().clone();

        let shorter_media = Media {
            length: Some(TickLen::try_from(5 * TICKS_PER_SECOND).unwrap()),
            ..initial_media
        };
        let (reloaded, outcome) =
            apply_reloaded_probe(&doc, media_id, &shorter_media).expect("reload");

        assert!(outcome.duration_changed);
        assert_eq!(outcome.markers_preserved, 2);
        let seq = reloaded.sequences.get(seq_id).unwrap();
        assert_eq!(seq.markers.len(), 2);
    }
}
