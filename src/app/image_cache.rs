use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{AsyncReadExt, FutureExt, future::Shared};
use gpui::{
    AnyElement, App, AppContext, Asset, AssetLogger, Bounds, Element, ElementId, Entity,
    GlobalElementId, ImageAssetLoader, ImageCache, ImageCacheError, ImageFormat,
    InspectorElementId, IntoElement, LayoutId, Pixels, RenderImage, Resource, Task, WeakEntity,
    Window,
};
use parking_lot::Mutex;

mod gif_stream;

pub const DEFAULT_MAX_IMAGE_CACHE_BYTES: usize = 64 * 1024 * 1024;
pub const DEFAULT_MAX_IMAGE_CACHE_ENTRIES: usize = 256;
const DEFAULT_FAILED_RETRY_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Clone)]
enum LoadedImageAsset {
    StaticOrSmall {
        image: Arc<RenderImage>,
        orig_dims: Option<(u32, u32)>,
    },
    StreamingGif {
        first_frame: Arc<RenderImage>,
        first_delay: Duration,
        decoder: Arc<Mutex<Option<gif_stream::GifStreamDecoder>>>,
        orig_dims: (u32, u32),
    },
}

impl LoadedImageAsset {
    fn primary_image(&self) -> Arc<RenderImage> {
        match self {
            Self::StaticOrSmall { image, .. } => image.clone(),
            Self::StreamingGif { first_frame, .. } => first_frame.clone(),
        }
    }
}

#[derive(Clone)]
enum PredecodedGifStep {
    Frame {
        image: Arc<RenderImage>,
        delay: Duration,
        decoder: Arc<Mutex<Option<gif_stream::GifStreamDecoder>>>,
    },
    Finished {
        decoder: Arc<Mutex<Option<gif_stream::GifStreamDecoder>>>,
    },
}

type AssetLoadTask = Shared<Task<Result<LoadedImageAsset, ImageCacheError>>>;
type PredecodeTask = Shared<Task<Result<PredecodedGifStep, ImageCacheError>>>;

struct StreamingGifState {
    load_id: u64,
    next_step_id: u64,
    current_frame: Arc<RenderImage>,
    current_delay: Duration,
    frame_shown_at: Instant,
    decoder: Option<gif_stream::GifStreamDecoder>,
    next_ready: Option<(Arc<RenderImage>, Duration)>,
    predecode_task: Option<(u64, PredecodeTask)>,
    timer_task: Option<Task<()>>,
    finished: bool,
    last_advanced_epoch: u64,
    decoder_bytes: usize,
}

impl StreamingGifState {
    fn total_bytes(&self) -> usize {
        self.decoder_bytes
            + render_image_bytes(&self.current_frame)
            + self
                .next_ready
                .as_ref()
                .map_or(0, |(img, _)| render_image_bytes(img))
    }

    fn apply_predecoded_step(&mut self, result: Result<PredecodedGifStep, ImageCacheError>) {
        match result {
            Ok(PredecodedGifStep::Frame {
                image,
                delay,
                decoder,
            }) => {
                if let Some(dec) = decoder.lock().take() {
                    self.decoder_bytes = dec.memory_bytes();
                    self.decoder = Some(dec);
                }
                self.next_ready = Some((image, delay));
            }
            Ok(PredecodedGifStep::Finished { decoder }) => {
                if let Some(dec) = decoder.lock().take() {
                    self.decoder_bytes = dec.memory_bytes();
                    self.decoder = Some(dec);
                }
                self.finished = true;
            }
            Err(_) => {
                self.finished = true;
            }
        }
    }
}

enum EntryState {
    Loading {
        load_id: u64,
        task: AssetLoadTask,
    },
    Loaded(Arc<RenderImage>),
    StreamingGif(StreamingGifState),
    Failed {
        error: ImageCacheError,
        failed_at: Instant,
    },
}

struct CacheEntry {
    state: EntryState,
    bytes: usize,
    last_frame: u64,
}

impl CacheEntry {
    fn take_loaded_image(&mut self) -> Option<Arc<RenderImage>> {
        match &mut self.state {
            EntryState::Loaded(image) => Some(image.clone()),
            EntryState::StreamingGif(state) => Some(state.current_frame.clone()),
            EntryState::Loading { task, .. } => task
                .now_or_never()
                .and_then(Result::ok)
                .map(|asset| asset.primary_image()),
            EntryState::Failed { .. } => None,
        }
    }
}

/// Per-window bounded LRU cache for decoded `RenderImage` bitmaps.
///
/// Evicts the least-recently-used images not needed in the active frame whenever total decoded
/// pixel memory or entry count exceeds the configured budget, calling `App::drop_image` so both
/// CPU buffers and GPU sprite-atlas allocations are reclaimed together.
pub struct BoundedImageCache {
    self_handle: WeakEntity<Self>,
    entries: HashMap<Resource, CacheEntry>,
    lru: VecDeque<Resource>,
    total_bytes: usize,
    max_bytes: usize,
    max_entries: usize,
    frame_epoch: u64,
    next_load_id: u64,
    failed_retry_cooldown: Duration,
    streaming_gif_threshold_bytes: usize,
    pending_drops: Vec<Arc<RenderImage>>,
}

impl BoundedImageCache {
    pub fn new(cx: &mut App) -> Entity<Self> {
        Self::with_limits(
            DEFAULT_MAX_IMAGE_CACHE_BYTES,
            DEFAULT_MAX_IMAGE_CACHE_ENTRIES,
            cx,
        )
    }

    pub fn with_limits(max_bytes: usize, max_entries: usize, cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|cx| Self {
            self_handle: cx.weak_entity(),
            entries: HashMap::new(),
            lru: VecDeque::new(),
            total_bytes: 0,
            max_bytes,
            max_entries: max_entries.max(1),
            frame_epoch: 1,
            next_load_id: 1,
            failed_retry_cooldown: DEFAULT_FAILED_RETRY_COOLDOWN,
            streaming_gif_threshold_bytes: gif_stream::DEFAULT_STREAMING_GIF_THRESHOLD_BYTES,
            pending_drops: Vec::new(),
        });
        cx.observe_release(&entity, |cache, cx| cache.clear_on_release(cx))
            .detach();
        entity
    }

    /// Advances the active frame marker and releases any atlas textures queued by an earlier
    /// windowless `clear`.
    ///
    /// Eviction is deferred to [`Self::end_frame`] so elements rendered later in the same frame can
    /// mark `last_frame` before active-frame pinning is evaluated.
    pub fn begin_frame(&mut self, window: &mut Window, cx: &mut App) {
        self.frame_epoch = self.frame_epoch.wrapping_add(1);
        for image in self.pending_drops.drain(..) {
            cx.drop_image(image, Some(window));
        }
    }

    /// Reclaims any budget excess after all elements in the current frame have marked their active
    /// images via [`Self::load`].
    pub fn end_frame(&mut self, window: &mut Window, cx: &mut App) {
        self.evict_to_budget(window, cx);
    }

    /// Drops all cached bitmaps (used when switching or closing workspaces).
    ///
    /// Atlas textures are queued and released once on the next `begin_frame` (or on entity
    /// release) so windowless callers never double-scan `App::windows` or miss an updating window.
    pub fn clear(&mut self, _cx: &mut App) {
        self.lru.clear();
        self.total_bytes = 0;
        for (_, mut entry) in std::mem::take(&mut self.entries) {
            if let Some(image) = entry.take_loaded_image() {
                self.pending_drops.push(image);
            }
        }
    }

    fn clear_on_release(&mut self, cx: &mut App) {
        self.lru.clear();
        self.total_bytes = 0;
        for (_, mut entry) in std::mem::take(&mut self.entries) {
            if let Some(image) = entry.take_loaded_image() {
                cx.drop_image(image, None);
            }
        }
        for image in self.pending_drops.drain(..) {
            cx.drop_image(image, None);
        }
    }

    #[cfg(test)]
    pub(crate) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn total_load_requests(&self) -> u64 {
        self.next_load_id.saturating_sub(1)
    }

    #[cfg(test)]
    pub(crate) fn set_failed_retry_cooldown(&mut self, cooldown: Duration) {
        self.failed_retry_cooldown = cooldown;
    }

    #[cfg(test)]
    pub(crate) fn set_streaming_gif_threshold_bytes(&mut self, bytes: usize) {
        self.streaming_gif_threshold_bytes = bytes;
    }

    #[cfg(test)]
    pub(crate) fn is_streaming_gif(&self, path: &std::path::Path) -> bool {
        let resource: Resource = path.to_path_buf().into();
        matches!(
            self.entries.get(&resource).map(|e| &e.state),
            Some(EntryState::StreamingGif(_))
        )
    }

    pub fn load(
        &mut self,
        source: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        enum HitAction {
            ReturnLoaded(Arc<RenderImage>),
            ReturnStreamingGif,
            ReturnFailed(ImageCacheError),
            ReturnPending,
            PollCompleted {
                load_id: u64,
                result: Result<LoadedImageAsset, ImageCacheError>,
            },
            RetryExpiredFailed,
        }

        let action = self
            .entries
            .get_mut(source)
            .map(|entry| match &mut entry.state {
                EntryState::Loaded(image) => HitAction::ReturnLoaded(image.clone()),
                EntryState::StreamingGif(_) => HitAction::ReturnStreamingGif,
                EntryState::Failed { error, failed_at } => {
                    if failed_at.elapsed() >= self.failed_retry_cooldown {
                        HitAction::RetryExpiredFailed
                    } else {
                        HitAction::ReturnFailed(error.clone())
                    }
                }
                EntryState::Loading { load_id, task } => match task.clone().now_or_never() {
                    Some(result) => HitAction::PollCompleted {
                        load_id: *load_id,
                        result,
                    },
                    None => HitAction::ReturnPending,
                },
            });

        match action {
            Some(HitAction::ReturnLoaded(image)) => {
                self.touch_lru(source);
                if let Some(entry) = self.entries.get_mut(source) {
                    entry.last_frame = self.frame_epoch;
                }
                return Some(Ok(image));
            }
            Some(HitAction::ReturnStreamingGif) => {
                self.touch_lru(source);
                let frame = self.step_streaming_gif(source, window, cx);
                return Some(Ok(frame));
            }
            Some(HitAction::ReturnFailed(error)) => {
                // Do not refresh LRU or pin `last_frame`: failed entries stay evictable.
                return Some(Err(error));
            }
            Some(HitAction::ReturnPending) => {
                self.touch_lru(source);
                if let Some(entry) = self.entries.get_mut(source) {
                    entry.last_frame = self.frame_epoch;
                }
                return None;
            }
            Some(HitAction::PollCompleted { load_id, result }) => {
                let completed = self.complete_entry(source, load_id, result.clone());
                if completed && result.is_ok() {
                    self.touch_lru(source);
                    if let Some(entry) = self.entries.get_mut(source) {
                        entry.last_frame = self.frame_epoch;
                    }
                }
                return match result {
                    Ok(LoadedImageAsset::StaticOrSmall { image, .. }) => Some(Ok(image)),
                    Ok(LoadedImageAsset::StreamingGif { .. }) => {
                        let frame = self.step_streaming_gif(source, window, cx);
                        Some(Ok(frame))
                    }
                    Err(err) => Some(Err(err)),
                };
            }
            Some(HitAction::RetryExpiredFailed) => {
                self.remove_entry(source);
            }
            None => {}
        }

        let load_id = self.next_load_id;
        self.next_load_id = self.next_load_id.wrapping_add(1);

        let target_max_width = target_display_max_width(window);
        let streaming_threshold = self.streaming_gif_threshold_bytes;
        let task = spawn_image_load_task(source.clone(), target_max_width, streaming_threshold, cx);
        self.entries.insert(
            source.clone(),
            CacheEntry {
                state: EntryState::Loading {
                    load_id,
                    task: task.clone(),
                },
                bytes: 0,
                last_frame: self.frame_epoch,
            },
        );
        self.lru.push_back(source.clone());

        let weak_cache = self.self_handle.clone();
        let key = source.clone();
        let entity = window.current_view();
        window
            .spawn(cx, async move |cx| {
                let result = task.await;
                let should_notify = cx
                    .update(|window, cx| {
                        weak_cache
                            .update(cx, |cache, cx| {
                                cache.finish_load(&key, load_id, result, window, cx)
                            })
                            .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if should_notify {
                    cx.on_next_frame(move |_, cx| {
                        cx.notify(entity);
                    });
                }
            })
            .detach();

        None
    }

    fn step_streaming_gif(
        &mut self,
        source: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Arc<RenderImage> {
        let frame_epoch = self.frame_epoch;
        let mut dropped_frame = None;
        let mut need_predecode = None;
        let mut need_timer = None;

        let (current_frame, new_bytes) = {
            let entry = self
                .entries
                .get_mut(source)
                .expect("StreamingGif entry must exist");
            entry.last_frame = frame_epoch;
            let EntryState::StreamingGif(state) = &mut entry.state else {
                unreachable!("expected StreamingGif entry state");
            };

            if state.last_advanced_epoch == frame_epoch {
                return state.current_frame.clone();
            }
            state.last_advanced_epoch = frame_epoch;

            if let Some((_, task)) = &state.predecode_task
                && let Some(result) = task.clone().now_or_never()
            {
                state.predecode_task = None;
                state.apply_predecoded_step(result);
            }

            if state.next_ready.is_some() && state.frame_shown_at.elapsed() >= state.current_delay {
                let (next_frame, next_delay) = state.next_ready.take().unwrap();
                let old_frame = std::mem::replace(&mut state.current_frame, next_frame);
                dropped_frame = Some(old_frame);
                let next_shown = state.frame_shown_at + state.current_delay;
                state.frame_shown_at = if next_shown.elapsed() > state.current_delay {
                    Instant::now()
                } else {
                    next_shown
                };
                state.current_delay = next_delay;
                state.timer_task = None;
            }

            if !state.finished
                && state.next_ready.is_none()
                && state.predecode_task.is_none()
                && let Some(decoder) = state.decoder.take()
            {
                let step_id = state.next_step_id;
                state.next_step_id = state.next_step_id.wrapping_add(1);
                need_predecode = Some((state.load_id, step_id, decoder));
            } else if !state.finished && state.next_ready.is_some() && state.timer_task.is_none() {
                let remaining = state
                    .current_delay
                    .saturating_sub(state.frame_shown_at.elapsed());
                need_timer = Some((state.load_id, remaining));
            }

            (state.current_frame.clone(), state.total_bytes())
        };

        if let Some(old_frame) = dropped_frame {
            cx.drop_image(old_frame, Some(window));
        }

        self.set_entry_bytes(source, new_bytes);

        if let Some((load_id, step_id, mut decoder)) = need_predecode {
            let task = cx
                .background_executor()
                .spawn(async move {
                    match decoder.decode_next_step()? {
                        gif_stream::GifStep::Frame { image, delay } => {
                            Ok(PredecodedGifStep::Frame {
                                image,
                                delay,
                                decoder: Arc::new(Mutex::new(Some(decoder))),
                            })
                        }
                        gif_stream::GifStep::Finished => Ok(PredecodedGifStep::Finished {
                            decoder: Arc::new(Mutex::new(Some(decoder))),
                        }),
                    }
                })
                .shared();

            if let Some(entry) = self.entries.get_mut(source)
                && let EntryState::StreamingGif(state) = &mut entry.state
                && state.load_id == load_id
            {
                state.predecode_task = Some((step_id, task.clone()));
            }

            let weak_cache = self.self_handle.clone();
            let key = source.clone();
            let entity = window.current_view();
            window
                .spawn(cx, async move |cx| {
                    let result = task.await;
                    let should_notify = cx
                        .update(|window, cx| {
                            weak_cache
                                .update(cx, |cache, cx| {
                                    cache.finish_gif_predecode(
                                        &key, load_id, step_id, result, entity, window, cx,
                                    )
                                })
                                .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    if should_notify {
                        cx.on_next_frame(move |_, cx| {
                            cx.notify(entity);
                        });
                    }
                })
                .detach();
        } else if let Some((load_id, remaining)) = need_timer {
            let entity = window.current_view();
            self.schedule_gif_frame_timer(source, load_id, remaining, entity, window, cx);
        }

        current_frame
    }

    fn finish_gif_predecode(
        &mut self,
        source: &Resource,
        load_id: u64,
        step_id: u64,
        result: Result<PredecodedGifStep, ImageCacheError>,
        entity: gpui::EntityId,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let mut schedule_remaining = None;
        let new_bytes = {
            let Some(entry) = self.entries.get_mut(source) else {
                return false;
            };
            let EntryState::StreamingGif(state) = &mut entry.state else {
                return false;
            };
            if state.load_id != load_id {
                return false;
            }
            if !matches!(state.predecode_task, Some((id, _)) if id == step_id) {
                return false;
            }
            state.predecode_task = None;
            state.apply_predecoded_step(result);

            if !state.finished && state.next_ready.is_some() {
                let remaining = state
                    .current_delay
                    .saturating_sub(state.frame_shown_at.elapsed());
                if remaining.is_zero() {
                    schedule_remaining = Some(Duration::ZERO);
                } else if state.timer_task.is_none() {
                    schedule_remaining = Some(remaining);
                }
            }
            state.total_bytes()
        };

        self.set_entry_bytes(source, new_bytes);

        match schedule_remaining {
            Some(Duration::ZERO) => true,
            Some(remaining) => {
                self.schedule_gif_frame_timer(source, load_id, remaining, entity, window, cx);
                false
            }
            None => false,
        }
    }

    fn schedule_gif_frame_timer(
        &mut self,
        source: &Resource,
        load_id: u64,
        delay: Duration,
        entity: gpui::EntityId,
        window: &mut Window,
        cx: &mut App,
    ) {
        if delay <= Duration::from_millis(20) {
            window.on_next_frame(move |_, cx| {
                cx.notify(entity);
            });
            return;
        }

        let sleep_dur = delay.saturating_sub(Duration::from_millis(8));
        let weak_cache = self.self_handle.clone();
        let key = source.clone();
        let executor = cx.background_executor().clone();
        let task = window.spawn(cx, async move |cx| {
            executor.timer(sleep_dur).await;
            let should_notify = cx
                .update(|_, cx| {
                    weak_cache
                        .update(cx, |cache, _| {
                            let Some(entry) = cache.entries.get_mut(&key) else {
                                return false;
                            };
                            let EntryState::StreamingGif(state) = &mut entry.state else {
                                return false;
                            };
                            if state.load_id != load_id {
                                return false;
                            }
                            state.timer_task = None;
                            !state.finished
                        })
                        .unwrap_or(false)
                })
                .unwrap_or(false);
            if should_notify {
                cx.on_next_frame(move |_, cx| {
                    cx.notify(entity);
                });
            }
        });

        if let Some(entry) = self.entries.get_mut(source)
            && let EntryState::StreamingGif(state) = &mut entry.state
            && state.load_id == load_id
        {
            state.timer_task = Some(task);
        }
    }

    fn set_entry_bytes(&mut self, source: &Resource, new_bytes: usize) {
        if let Some(entry) = self.entries.get_mut(source) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(entry.bytes)
                .saturating_add(new_bytes);
            entry.bytes = new_bytes;
        }
    }

    fn finish_load(
        &mut self,
        source: &Resource,
        load_id: u64,
        result: Result<LoadedImageAsset, ImageCacheError>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if !self.complete_entry(source, load_id, result) {
            return false;
        }
        self.evict_to_budget(window, cx);
        true
    }

    fn complete_entry(
        &mut self,
        source: &Resource,
        load_id: u64,
        result: Result<LoadedImageAsset, ImageCacheError>,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(source) else {
            return false;
        };
        if !matches!(entry.state, EntryState::Loading { load_id: id, .. } if id == load_id) {
            return false;
        }

        match result {
            Ok(LoadedImageAsset::StaticOrSmall { image, orig_dims }) => {
                let dims = orig_dims.or_else(|| {
                    (image.frame_count() > 0)
                        .then(|| image.size(0))
                        .and_then(|sz| {
                            (sz.width.0 > 0 && sz.height.0 > 0)
                                .then_some((sz.width.0 as u32, sz.height.0 as u32))
                        })
                });
                record_loaded_dimensions(source, dims);
                let bytes = render_image_bytes(&image);
                entry.bytes = bytes;
                entry.state = EntryState::Loaded(image);
                self.total_bytes = self.total_bytes.saturating_add(bytes);
            }
            Ok(LoadedImageAsset::StreamingGif {
                first_frame,
                first_delay,
                decoder,
                orig_dims,
            }) => {
                record_loaded_dimensions(source, Some(orig_dims));
                let Some(decoder) = decoder.lock().take() else {
                    entry.bytes = render_image_bytes(&first_frame);
                    entry.state = EntryState::Loaded(first_frame);
                    self.total_bytes = self.total_bytes.saturating_add(entry.bytes);
                    return true;
                };
                let decoder_bytes = decoder.memory_bytes();
                let state = StreamingGifState {
                    load_id,
                    next_step_id: 1,
                    current_frame: first_frame,
                    current_delay: first_delay,
                    frame_shown_at: Instant::now(),
                    decoder: Some(decoder),
                    next_ready: None,
                    predecode_task: None,
                    timer_task: None,
                    finished: false,
                    last_advanced_epoch: 0,
                    decoder_bytes,
                };
                let bytes = state.total_bytes();
                entry.bytes = bytes;
                entry.state = EntryState::StreamingGif(state);
                self.total_bytes = self.total_bytes.saturating_add(bytes);
            }
            Err(error) => {
                if let Resource::Uri(url) = source {
                    crate::http::mark_url_failed(url.as_ref());
                }
                entry.bytes = 0;
                entry.state = EntryState::Failed {
                    error,
                    failed_at: Instant::now(),
                };
            }
        }
        true
    }

    fn remove_entry(&mut self, key: &Resource) -> Option<CacheEntry> {
        if let Some(pos) = self.lru.iter().rposition(|entry| entry == key) {
            self.lru.remove(pos);
        }
        let entry = self.entries.remove(key)?;
        self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        Some(entry)
    }

    fn touch_lru(&mut self, key: &Resource) {
        if self.lru.back() == Some(key) {
            return;
        }
        if let Some(pos) = self.lru.iter().rposition(|entry| entry == key) {
            self.lru.remove(pos);
        }
        self.lru.push_back(key.clone());
    }

    fn prune_expired_failed(&mut self) {
        let cooldown = self.failed_retry_cooldown;
        let mut removed = false;
        self.entries.retain(|_, entry| {
            let expired = matches!(
                entry.state,
                EntryState::Failed { failed_at, .. } if failed_at.elapsed() >= cooldown
            );
            if expired {
                removed = true;
            }
            !expired
        });
        if removed {
            self.lru.retain(|key| self.entries.contains_key(key));
        }
    }

    fn evict_to_budget(&mut self, window: &mut Window, cx: &mut App) {
        self.prune_expired_failed();

        while self.total_bytes > self.max_bytes || self.entries.len() > self.max_entries {
            let over_bytes = self.total_bytes > self.max_bytes;
            let over_entries = self.entries.len() > self.max_entries;

            let victim_idx = if over_bytes {
                self.lru
                    .iter()
                    .position(|key| {
                        self.entries.get(key).is_some_and(|entry| {
                            entry.last_frame != self.frame_epoch && entry.bytes > 0
                        })
                    })
                    .or_else(|| self.find_entry_eviction_victim(over_entries))
            } else {
                self.find_entry_eviction_victim(over_entries)
            };

            let Some(idx) = victim_idx else {
                break;
            };
            let Some(key) = self.lru.remove(idx) else {
                break;
            };
            if let Some(mut entry) = self.entries.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                if let Some(image) = entry.take_loaded_image() {
                    cx.drop_image(image, Some(window));
                }
            }
        }
    }

    fn find_entry_eviction_victim(&self, over_entries: bool) -> Option<usize> {
        if !over_entries {
            return None;
        }
        // Evict failed entries before sacrificing live decoded images or active loads.
        self.lru
            .iter()
            .position(|key| {
                self.entries
                    .get(key)
                    .is_some_and(|entry| matches!(entry.state, EntryState::Failed { .. }))
            })
            .or_else(|| {
                self.lru.iter().position(|key| {
                    self.entries
                        .get(key)
                        .is_some_and(|entry| entry.last_frame != self.frame_epoch)
                })
            })
    }
}

impl ImageCache for BoundedImageCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        BoundedImageCache::load(self, resource, window, cx)
    }
}

/// Scopes a [`BoundedImageCache`] over a subtree and guarantees `begin_frame`/`end_frame`
/// bracket the entire layout, prepaint, and paint pass before budget eviction runs.
pub struct BoundedImageCacheScope {
    cache: Entity<BoundedImageCache>,
    child: Option<AnyElement>,
}

pub fn bounded_image_cache(
    cache: Entity<BoundedImageCache>,
    child: impl IntoElement,
) -> BoundedImageCacheScope {
    BoundedImageCacheScope {
        cache,
        child: Some(child.into_any_element()),
    }
}

impl IntoElement for BoundedImageCacheScope {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for BoundedImageCacheScope {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.cache
            .update(cx, |cache, cx| cache.begin_frame(window, cx));
        let mut child = self
            .child
            .take()
            .expect("BoundedImageCacheScope child already taken");
        let layout_id = window.with_image_cache(Some(self.cache.clone().into()), |window| {
            child.request_layout(window, cx)
        });
        (layout_id, child)
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        window.with_image_cache(Some(self.cache.clone().into()), |window| {
            child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_image_cache(Some(self.cache.clone().into()), |window| {
            child.paint(window, cx);
        });
        self.cache
            .update(cx, |cache, cx| cache.end_frame(window, cx));
    }
}

fn record_loaded_dimensions(source: &Resource, dims: Option<(u32, u32)>) {
    match source {
        Resource::Uri(url) => {
            crate::http::mark_url_loaded_with_size(url.as_ref(), dims);
        }
        Resource::Path(path) => {
            if let Some((w, h)) = dims {
                let key = path.to_string_lossy();
                crate::http::record_image_size(key.as_ref(), w, h);
            }
        }
        _ => {}
    }
}

fn target_display_max_width(window: &Window) -> u32 {
    let scale = window.scale_factor().max(1.0);
    let max_live_w = f32::from(
        crate::editor::layout::MAX_CONTENT_WIDTH_LIVE
            - crate::editor::layout::CONTENT_HORIZONTAL_PADDING,
    );
    // Keep 2x supersampling (minimum 1920px) so crisp diagram text and 1px lines
    // never suffer CPU-side pre-blur or per-frame resize overhead on normal HD GIFs.
    ((max_live_w * scale * 2.0).ceil() as u32).max(1920)
}

fn load_gif_asset(
    bytes: Vec<u8>,
    target_max_width: u32,
    streaming_threshold: usize,
) -> Result<LoadedImageAsset, ImageCacheError> {
    match gif_stream::load_gif_bytes(bytes, target_max_width, streaming_threshold)? {
        gif_stream::GifLoadResult::Full { image, orig_dims } => {
            Ok(LoadedImageAsset::StaticOrSmall {
                image,
                orig_dims: Some(orig_dims),
            })
        }
        gif_stream::GifLoadResult::Streaming {
            first_frame,
            first_delay,
            decoder,
            orig_dims,
        } => Ok(LoadedImageAsset::StreamingGif {
            first_frame,
            first_delay,
            decoder: Arc::new(Mutex::new(Some(decoder))),
            orig_dims,
        }),
    }
}

fn non_gif_format_from_bytes(bytes: &[u8]) -> ImageFormat {
    match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => ImageFormat::Png,
        Ok(image::ImageFormat::Jpeg) => ImageFormat::Jpeg,
        Ok(image::ImageFormat::WebP) => ImageFormat::Webp,
        Ok(image::ImageFormat::Bmp) => ImageFormat::Bmp,
        Ok(image::ImageFormat::Tiff) => ImageFormat::Tiff,
        Ok(image::ImageFormat::Gif) => ImageFormat::Gif,
        _ => ImageFormat::Svg,
    }
}

fn spawn_image_load_task(
    source: Resource,
    target_max_width: u32,
    streaming_threshold: usize,
    cx: &mut App,
) -> AssetLoadTask {
    match &source {
        Resource::Path(path) => {
            let path = path.clone();
            let fallback_fut = AssetLogger::<ImageAssetLoader>::load(source, cx);
            cx.background_executor()
                .spawn(async move {
                    if gif_stream::sniff_file_is_gif(path.as_ref()).unwrap_or(false) {
                        let bytes = std::fs::read(path.as_ref())
                            .map_err(|err| ImageCacheError::Io(Arc::new(err)))?;
                        return load_gif_asset(bytes, target_max_width, streaming_threshold);
                    }
                    let image = fallback_fut.await?;
                    Ok(LoadedImageAsset::StaticOrSmall {
                        image,
                        orig_dims: None,
                    })
                })
                .shared()
        }
        Resource::Uri(uri) if gif_stream::uri_looks_like_gif(uri.as_ref()) => {
            let uri = uri.clone();
            let client = cx.http_client();
            let svg_renderer = cx.svg_renderer();
            cx.background_executor()
                .spawn(async move {
                    let mut response =
                        client
                            .get(uri.as_ref(), ().into(), true)
                            .await
                            .map_err(|err| {
                                ImageCacheError::Other(Arc::new(
                                    err.context(format!("loading image asset from {uri:?}")),
                                ))
                            })?;
                    let mut body = Vec::new();
                    response
                        .body_mut()
                        .read_to_end(&mut body)
                        .await
                        .map_err(|err| ImageCacheError::Io(Arc::new(err)))?;
                    if !response.status().is_success() {
                        let mut body_text = String::from_utf8_lossy(&body).into_owned();
                        let first_line = body_text.lines().next().unwrap_or("").trim_end();
                        body_text.truncate(first_line.len());
                        return Err(ImageCacheError::BadStatus {
                            uri,
                            status: response.status(),
                            body: body_text,
                        });
                    }
                    if gif_stream::is_gif_magic(&body) {
                        load_gif_asset(body, target_max_width, streaming_threshold)
                    } else {
                        let format = non_gif_format_from_bytes(&body);
                        let image = gpui::Image::from_bytes(format, body)
                            .to_image_data(svg_renderer)
                            .map_err(ImageCacheError::from)?;
                        Ok(LoadedImageAsset::StaticOrSmall {
                            image,
                            orig_dims: None,
                        })
                    }
                })
                .shared()
        }
        _ => {
            let fut = AssetLogger::<ImageAssetLoader>::load(source, cx);
            cx.background_executor()
                .spawn(async move {
                    let image = fut.await?;
                    Ok(LoadedImageAsset::StaticOrSmall {
                        image,
                        orig_dims: None,
                    })
                })
                .shared()
        }
    }
}

fn render_image_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|frame| image.as_bytes(frame))
        .map(<[u8]>::len)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{IntoElement, ParentElement, Render, Styled, TestAppContext, div, img};
    use std::path::{Path, PathBuf};

    struct CacheTestView {
        cache: Entity<BoundedImageCache>,
        sources: Vec<PathBuf>,
    }

    impl Render for CacheTestView {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            bounded_image_cache(
                self.cache.clone(),
                div().children(
                    self.sources
                        .iter()
                        .map(|path| img(path.clone()).w(gpui::px(16.0)).h(gpui::px(16.0))),
                ),
            )
        }
    }

    fn write_bmp(path: &Path, width: u32, height: u32) {
        assert_eq!(
            width % 4,
            0,
            "width must be a multiple of 4 to avoid padding"
        );
        let pixel_bytes = (width * height * 3) as usize;
        let file_size = (54 + pixel_bytes) as u32;
        let mut bytes = Vec::with_capacity(file_size as usize);
        bytes.extend_from_slice(b"BM");
        bytes.extend_from_slice(&file_size.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&54u32.to_le_bytes());
        bytes.extend_from_slice(&40u32.to_le_bytes());
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&24u16.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 24]);
        bytes.resize(file_size as usize, 0x7Fu8);
        std::fs::write(path, bytes).unwrap();
    }

    fn write_two_frame_1x1_gif(path: &Path) {
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            b'G', b'I', b'F', b'8', b'9', b'a',
            0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00,
            0x00, 0x00, 0x00, 0xFF, 0x00, 0x00,
            0x21, 0xF9, 0x04, 0x04, 0x05, 0x00, 0x00, 0x00,
            0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
            0x02, 0x02, 0x44, 0x01, 0x00,
            0x21, 0xF9, 0x04, 0x04, 0x05, 0x00, 0x00, 0x00,
            0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
            0x02, 0x02, 0x44, 0x01, 0x00,
            0x3B,
        ];
        std::fs::write(path, bytes).unwrap();
    }

    fn render_sources(
        view: &Entity<CacheTestView>,
        sources: Vec<PathBuf>,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.sources = sources;
                cx.notify();
            });
        });
        cx.run_until_parked();
        // `TestWindow` does not pump `on_request_frame`, so notify once after background
        // decoding finishes to drive the second frame that polls `Loaded` and evicts.
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
    }

    impl BoundedImageCache {
        fn contains_path(&self, path: &Path) -> bool {
            let resource: Resource = path.to_path_buf().into();
            self.entries.contains_key(&resource)
        }
    }

    #[gpui::test]
    fn evicts_least_recently_used_by_pixel_bytes_across_frames(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p1 = dir.path().join("one.bmp");
        let p2 = dir.path().join("two.bmp");
        let p3 = dir.path().join("three.bmp");
        // 64x64 BGRA = 16,384 B; budget 35,000 B fits 2 images cleanly.
        write_bmp(&p1, 64, 64);
        write_bmp(&p2, 64, 64);
        write_bmp(&p3, 64, 64);

        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::with_limits(35_000, 16, cx),
            sources: Vec::new(),
        });
        let cache = view.read_with(cx, |v, _| v.cache.clone());

        render_sources(&view, vec![p1.clone()], cx);
        render_sources(&view, vec![p2.clone()], cx);
        // Re-touch p1 so p2 becomes least recently used.
        render_sources(&view, vec![p1.clone()], cx);
        render_sources(&view, vec![p3.clone()], cx);

        cache.read_with(cx, |c, _| {
            assert!(c.contains_path(&p1));
            assert!(!c.contains_path(&p2));
            assert!(c.contains_path(&p3));
            assert_eq!(c.total_bytes, 64 * 64 * 4 * 2);
        });
    }

    #[gpui::test]
    fn pins_active_frame_images_and_accounts_for_animated_frames(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p_static = dir.path().join("static.bmp");
        let p_anim = dir.path().join("anim.gif");
        let p_next = dir.path().join("next.bmp");
        // static: 4x4 BGRA = 64 B; anim: 2 frames of 1x1 = 8 B -> total 72 B > 70 B budget.
        write_bmp(&p_static, 4, 4);
        write_two_frame_1x1_gif(&p_anim);
        write_bmp(&p_next, 4, 4);

        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::with_limits(70, 16, cx),
            sources: Vec::new(),
        });
        render_sources(&view, vec![p_static.clone(), p_anim.clone()], cx);

        let cache = view.read_with(cx, |v, _| v.cache.clone());
        let anim_res: Resource = p_anim.clone().into();
        cache.read_with(cx, |c, _| {
            // Both visible in the same frame stay pinned even though 72 B > 70 B.
            assert_eq!(c.total_load_requests(), 2);
            assert!(c.contains_path(&p_static));
            assert!(c.contains_path(&p_anim));
            assert_eq!(c.total_bytes, 72);
            let item = match &c.entries[&anim_res].state {
                EntryState::Loaded(image) => image,
                _ => panic!("expected loaded anim"),
            };
            assert_eq!(item.frame_count(), 2);
        });

        // Once p_static and p_anim leave the rendered view, loading p_next evicts both.
        render_sources(&view, vec![p_next.clone()], cx);
        cache.read_with(cx, |c, _| {
            assert!(!c.contains_path(&p_static));
            assert!(!c.contains_path(&p_anim));
            assert!(c.contains_path(&p_next));
            assert_eq!(c.total_bytes, 4 * 4 * 4);
        });
    }

    #[gpui::test]
    fn begin_frame_evicts_post_spike_excess_without_new_loads(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p_a = dir.path().join("a.bmp");
        let p_b = dir.path().join("b.bmp");
        // Each 8x8 BGRA = 256 B; budget 300 B fits only 1 image when unpinned.
        write_bmp(&p_a, 8, 8);
        write_bmp(&p_b, 8, 8);

        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::with_limits(300, 16, cx),
            sources: Vec::new(),
        });
        let cache = view.read_with(cx, |v, _| v.cache.clone());

        // Frame spike pins both images at 512 B > 300 B.
        render_sources(&view, vec![p_a.clone(), p_b.clone()], cx);
        cache.read_with(cx, |c, _| assert_eq!(c.total_bytes, 512));

        // Next frame drops p_a and renders only already-cached p_b (no new loads).
        cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.sources = vec![p_b.clone()];
                cx.notify();
            });
        });
        cx.run_until_parked();

        cache.read_with(cx, |c, _| {
            assert!(!c.contains_path(&p_a));
            assert!(c.contains_path(&p_b));
            assert_eq!(c.total_bytes, 256);
        });
    }

    #[gpui::test]
    fn offscreen_completed_load_accounts_bytes_and_evicts_without_revisit(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p_a = dir.path().join("a.bmp");
        let p_b = dir.path().join("b.bmp");
        // Each 8x8 BGRA = 256 B; budget 300 B fits 1 image.
        write_bmp(&p_a, 8, 8);
        write_bmp(&p_b, 8, 8);

        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::with_limits(300, 16, cx),
            sources: Vec::new(),
        });
        let cache = view.read_with(cx, |v, _| v.cache.clone());

        // Load p_a fully first (256 B).
        render_sources(&view, vec![p_a.clone()], cx);

        // Start loading p_b in a single draw, then immediately scroll it off-screen before decode
        // finishes so `load(&p_b)` is never called a second time.
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.sources = vec![p_b.clone()];
                cx.notify();
            });
            window.refresh();
            window.draw(cx).clear();
            view.update(cx, |v, cx| {
                v.sources.clear();
                cx.notify();
            });
            window.refresh();
            window.draw(cx).clear();
        });
        cx.run_until_parked();

        // `finish_load` must have accounted p_b's 256 B and evicted p_a so total_bytes <= 300.
        cache.read_with(cx, |c, _| {
            assert!(!c.contains_path(&p_a));
            assert!(c.contains_path(&p_b));
            assert_eq!(c.total_bytes, 256);
        });
    }

    #[gpui::test]
    fn failed_load_recovers_after_cooldown_and_evicts_before_loaded(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p_good = dir.path().join("good.bmp");
        let p_missing = dir.path().join("missing.bmp");
        write_bmp(&p_good, 8, 8);

        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::with_limits(64 * 1024, 1, cx),
            sources: Vec::new(),
        });
        let cache = view.read_with(cx, |v, _| v.cache.clone());

        // Render missing image -> settles as Failed (0 bytes).
        render_sources(&view, vec![p_missing.clone()], cx);
        let missing_res: Resource = p_missing.clone().into();
        cache.read_with(cx, |c, _| {
            assert!(matches!(
                c.entries.get(&missing_res).map(|e| &e.state),
                Some(EntryState::Failed { .. })
            ));
            assert_eq!(c.total_bytes, 0);
        });

        // Rendering p_good with max_entries = 1 evicts the Failed entry.
        render_sources(&view, vec![p_good.clone()], cx);
        cache.read_with(cx, |c, _| {
            assert!(c.contains_path(&p_good));
            assert!(!c.contains_path(&p_missing));
            assert_eq!(c.total_bytes, 256);
        });

        // Now render p_missing again (cooldown active), create the file, then expire cooldown.
        render_sources(&view, vec![p_missing.clone()], cx);
        write_bmp(&p_missing, 8, 8);

        // Within cooldown, it stays Failed without retrying.
        render_sources(&view, vec![p_missing.clone()], cx);
        cache.read_with(cx, |c, _| {
            assert!(matches!(
                c.entries.get(&missing_res).map(|e| &e.state),
                Some(EntryState::Failed { .. })
            ));
        });

        // Once cooldown expires, the next render retries and decodes the newly created BMP.
        cx.update(|_, cx| {
            cache.update(cx, |c, _| c.set_failed_retry_cooldown(Duration::ZERO));
        });
        render_sources(&view, vec![p_missing.clone()], cx);
        cache.read_with(cx, |c, _| {
            assert!(matches!(
                c.entries.get(&missing_res).map(|e| &e.state),
                Some(EntryState::Loaded(_))
            ));
            assert_eq!(c.total_bytes, 256);
        });
    }

    #[gpui::test]
    fn clears_entries_and_drains_pending_drops_on_next_frame(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p_a = dir.path().join("a.bmp");
        let p_b = dir.path().join("b.bmp");
        write_bmp(&p_a, 32, 32);
        write_bmp(&p_b, 32, 32);

        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::new(cx),
            sources: Vec::new(),
        });
        render_sources(&view, vec![p_a, p_b], cx);

        let cache = view.read_with(cx, |v, _| v.cache.clone());
        cache.read_with(cx, |c, _| assert_eq!(c.total_bytes, 32 * 32 * 4 * 2));

        cx.update(|_, cx| {
            cache.update(cx, |c, cx| c.clear(cx));
        });
        cache.read_with(cx, |c, _| {
            assert!(c.entries.is_empty());
            assert_eq!(c.total_bytes, 0);
            assert_eq!(c.pending_drops.len(), 2);
        });
        cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.sources.clear();
                cx.notify();
            });
        });
        cx.run_until_parked();
        cache.read_with(cx, |c, _| assert!(c.pending_drops.is_empty()));
    }

    #[gpui::test]
    fn oversized_animated_gif_is_not_evicted_or_reloaded_across_frames(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p_anim = dir.path().join("anim.gif");
        // 2 frames of 1x1 = 8 B, strictly exceeding the 4 B budget on its own.
        write_two_frame_1x1_gif(&p_anim);

        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::with_limits(4, 16, cx),
            sources: Vec::new(),
        });
        let cache = view.read_with(cx, |v, _| v.cache.clone());

        render_sources(&view, vec![p_anim.clone()], cx);
        let anim_res: Resource = p_anim.clone().into();
        cache.read_with(cx, |c, _| {
            assert_eq!(c.total_load_requests(), 1);
            assert_eq!(c.total_bytes, 8);
            assert!(matches!(
                c.entries.get(&anim_res).map(|e| &e.state),
                Some(EntryState::Loaded(_))
            ));
        });

        // Simulate consecutive animation redraws while the oversized GIF stays visible.
        for _ in 0..5 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
            cx.run_until_parked();
            cache.read_with(cx, |c, _| {
                assert_eq!(
                    c.total_load_requests(),
                    1,
                    "visible oversized GIF must not be evicted and re-decoded across frames"
                );
                assert!(matches!(
                    c.entries.get(&anim_res).map(|e| &e.state),
                    Some(EntryState::Loaded(_))
                ));
            });
        }

        // Once scrolled off-screen, the oversized GIF is evicted at the end of that frame.
        cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.sources.clear();
                cx.notify();
            });
        });
        cx.run_until_parked();
        cache.read_with(cx, |c, _| {
            assert!(!c.contains_path(&p_anim));
            assert_eq!(c.total_bytes, 0);
        });
    }

    #[gpui::test]
    fn new_above_fold_load_does_not_evict_later_cached_image_mid_frame(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p_top = dir.path().join("top.bmp");
        let p_bottom = dir.path().join("bottom.bmp");
        // Each 8x8 BGRA = 256 B; budget 300 B fits only 1 image when unpinned.
        write_bmp(&p_top, 8, 8);
        write_bmp(&p_bottom, 8, 8);

        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::with_limits(300, 16, cx),
            sources: Vec::new(),
        });
        let cache = view.read_with(cx, |v, _| v.cache.clone());

        render_sources(&view, vec![p_bottom.clone()], cx);
        cache.read_with(cx, |c, _| assert_eq!(c.total_load_requests(), 1));

        // Now render `p_top` before `p_bottom` in the same frame: loading `p_top` must not
        // evict `p_bottom` before `p_bottom` has a chance to touch its `last_frame`.
        render_sources(&view, vec![p_top.clone(), p_bottom.clone()], cx);
        cache.read_with(cx, |c, _| {
            assert_eq!(c.total_load_requests(), 2);
            assert!(c.contains_path(&p_top));
            assert!(c.contains_path(&p_bottom));
            assert_eq!(c.total_bytes, 512);
        });
    }

    fn write_solid_animated_gif(
        path: &Path,
        width: u16,
        height: u16,
        colors: &[[u8; 4]],
        delay_cs: u16,
    ) {
        let mut buf = Vec::new();
        {
            let mut encoder = gif::Encoder::new(&mut buf, width, height, &[]).unwrap();
            encoder.set_repeat(gif::Repeat::Infinite).unwrap();
            for rgba in colors {
                let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
                for _ in 0..(width as usize * height as usize) {
                    pixels.extend_from_slice(rgba);
                }
                let mut frame = gif::Frame::from_rgba_speed(width, height, &mut pixels, 30);
                frame.delay = delay_cs;
                encoder.write_frame(&frame).unwrap();
            }
        }
        std::fs::write(path, buf).unwrap();
    }

    #[gpui::test]
    fn downsampled_gif_preserves_aspect_and_records_original_dimensions(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p_big = dir.path().join("big.gif");
        // 1624x812 exceeds DEFAULT_MAX_CONTENT_WIDTH_LIVE (812px at 1.0 scale) by 2x.
        write_solid_animated_gif(&p_big, 1624, 812, &[[255, 0, 0, 255], [0, 255, 0, 255]], 5);

        let bytes = std::fs::read(&p_big).unwrap();
        let loaded = gif_stream::load_gif_bytes(bytes, 812, 64 * 1024 * 1024)
            .ok()
            .expect("big gif loads");
        match loaded {
            gif_stream::GifLoadResult::Full { image, orig_dims } => {
                assert_eq!(orig_dims, (1624, 812));
                assert_eq!(image.frame_count(), 2);
                assert_eq!(
                    image.size(0),
                    gpui::size(gpui::DevicePixels(812), gpui::DevicePixels(406))
                );
            }
            gif_stream::GifLoadResult::Streaming { .. } => {
                panic!("expected Full when threshold > 2 downsampled frames");
            }
        }

        // Now verify through BoundedImageCache in a window: metadata keeps original dimensions while
        // streaming decoder downsamples oversized 4K+ GIFs to `target_display_max_width(window)`.
        let p_wider = dir.path().join("wider.gif");
        write_solid_animated_gif(
            &p_wider,
            3840,
            1920,
            &[[255, 0, 0, 255], [0, 255, 0, 255]],
            5,
        );
        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::new(cx),
            sources: Vec::new(),
        });
        let cache = view.read_with(cx, |v, _| v.cache.clone());
        let expected_w = cx.update(|window, _| target_display_max_width(window));
        let expected_dims = gif_stream::downsampled_dimensions(3840, 1920, expected_w);
        assert!(expected_dims.0 < 3840);
        cx.update(|_, cx| {
            cache.update(cx, |c, _| c.set_streaming_gif_threshold_bytes(1));
        });
        render_sources(&view, vec![p_wider.clone()], cx);

        let key = p_wider.to_string_lossy().into_owned();
        assert_eq!(
            crate::http::read_cache(|c| c.get_size(&key)),
            Some((3840, 1920))
        );
        cache.read_with(cx, |c, _| {
            assert!(c.is_streaming_gif(&p_wider));
            let res: Resource = p_wider.clone().into();
            let EntryState::StreamingGif(state) = &c.entries[&res].state else {
                panic!("expected StreamingGif");
            };
            assert_eq!(state.current_frame.frame_count(), 1);
            assert_eq!(
                state.current_frame.size(0),
                gpui::size(
                    gpui::DevicePixels(expected_dims.0 as i32),
                    gpui::DevicePixels(expected_dims.1 as i32)
                )
            );
        });
    }

    #[gpui::test]
    fn streaming_gif_advances_frames_drops_previous_texture_and_loops(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p_stream = dir.path().join("stream.gif");
        write_solid_animated_gif(
            &p_stream,
            32,
            16,
            &[[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]],
            2,
        );

        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::new(cx),
            sources: Vec::new(),
        });
        let cache = view.read_with(cx, |v, _| v.cache.clone());
        cx.update(|_, cx| {
            cache.update(cx, |c, _| c.set_streaming_gif_threshold_bytes(1));
        });

        render_sources(&view, vec![p_stream.clone()], cx);
        let res: Resource = p_stream.clone().into();

        let mut seen_ids = Vec::new();
        let initial_id = cache.read_with(cx, |c, _| {
            let EntryState::StreamingGif(state) = &c.entries[&res].state else {
                panic!("expected StreamingGif");
            };
            state.current_frame.id
        });
        seen_ids.push(initial_id);

        // Advance across all 3 frames plus loop back to frame 0 (4 total frame transitions).
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(25));
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
            cx.run_until_parked();

            let next_id = cache.read_with(cx, |c, _| {
                assert_eq!(c.total_load_requests(), 1);
                let EntryState::StreamingGif(state) = &c.entries[&res].state else {
                    panic!("expected StreamingGif");
                };
                assert_eq!(state.current_frame.frame_count(), 1);
                state.current_frame.id
            });
            seen_ids.push(next_id);
        }

        // Every frame step produced a distinct single-frame RenderImage ID without re-opening.
        assert!(seen_ids.windows(2).all(|w| w[0] != w[1]));
    }

    #[gpui::test]
    fn streaming_gif_evicts_cleanly_when_offscreen(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p_stream = dir.path().join("offscreen.gif");
        write_solid_animated_gif(&p_stream, 64, 32, &[[255, 0, 0, 255], [0, 255, 0, 255]], 2);

        let (view, cx) = cx.add_window_view(|_, cx| CacheTestView {
            cache: BoundedImageCache::with_limits(1024, 16, cx),
            sources: Vec::new(),
        });
        let cache = view.read_with(cx, |v, _| v.cache.clone());
        cx.update(|_, cx| {
            cache.update(cx, |c, _| c.set_streaming_gif_threshold_bytes(1));
        });

        render_sources(&view, vec![p_stream.clone()], cx);
        cache.read_with(cx, |c, _| {
            assert!(c.is_streaming_gif(&p_stream));
            assert!(c.total_bytes > 1024);
        });

        // Scrolling offscreen stops loading it and end_frame evicts it cleanly.
        cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.sources.clear();
                cx.notify();
            });
        });
        cx.run_until_parked();
        cache.read_with(cx, |c, _| {
            assert!(!c.contains_path(&p_stream));
            assert_eq!(c.total_bytes, 0);
        });
    }
}
