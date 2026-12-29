//! One extension's QuickJS, on its thread: the kit, the prelude and
//! `main.js` loaded into it, the bridge it reaches the host through, and
//! every call into it cut off at a CPU deadline.
//!
//! The bridge is one host function handed to the prelude as an argument
//! (`post`), so it lives only in the prelude's closure. Whatever reaches it
//! is parsed into [`Op`], a closed set; anything else is an error in the
//! extension's log. Effects (notices, overlay, log lines) are queued for the
//! worker to take after the call; storage and timers answer at once, since
//! `storage.get` returns a value and `storage.set` throws past a limit.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gentle_core::extensions::budget::HEAP_BYTES;
use gentle_core::extensions::log::LOG_LINE_MAX;
use gentle_core::extensions::{Notice, Timers, check_storage_set, is_valid_id};
use rquickjs::function::Opt;
use rquickjs::{
    Coerced, Context, Ctx, Exception, Function, Object, Persistent, Runtime, TypedArray, Value,
};
use serde_json::Map;

use super::super::clock;
use super::OUTPUT_QUEUE;
use crate::shared::backdrop::{KIT, MAX_POINTS, MAX_SHAPES, STRIDE, copy_f64s};

const PRELUDE: &str = include_str!("../prelude.js");
/// QuickJS's own stack limit (ADR 0005, Decision 3).
const STACK_BYTES: usize = 256 * 1024;

/// One operation an extension asked of the host, parsed from what reached
/// `post`.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Op {
    Notify {
        id: String,
        notice: Notice,
    },
    CloseNotice(String),
    /// `overlay.play(ms)`, as JS gave it: clamped where it becomes a
    /// duration.
    Overlay(f64),
    Log(String),
    StorageGet(String),
    StorageSet(String, serde_json::Value),
    StorageRemove(String),
    TimerAdd {
        ms: f64,
        repeat: bool,
    },
    TimerCancel(u64),
    Uptime,
}

/// Kinds that answer the call (a value, or an exception past a limit), so
/// their problems throw. The others' problems go to the log: they return
/// nothing the extension could check.
fn answered(kind: &str) -> bool {
    kind.starts_with("storage.") || kind.starts_with("timer.") || kind == "uptime"
}

impl Op {
    /// `post(kind, a, b)`. `Err` passes a JS exception through unchanged
    /// (one thrown by the value's own `toJSON`, or the interrupt); `Ok(Err)`
    /// is a malformed operation.
    fn parse<'js>(
        ctx: &Ctx<'js>,
        kind: &str,
        a: Option<Value<'js>>,
        b: Option<Value<'js>>,
    ) -> rquickjs::Result<Result<Op, String>> {
        let string = |v: &Option<Value<'js>>| {
            v.as_ref()
                .and_then(Value::as_string)
                .and_then(|s| s.to_string().ok())
        };
        let number = |v: &Option<Value<'js>>| v.as_ref().and_then(Value::as_number);
        let op = match kind {
            "notify" => {
                let json = to_json(ctx, a)?.unwrap_or(serde_json::Value::Null);
                Notice::from_json(&json)
                    .map(|(id, notice)| Op::Notify { id, notice })
                    .map_err(|e| format!("notify: {e}"))
            }
            "closeNotice" => match string(&a) {
                Some(id) if is_valid_id(&id) => Ok(Op::CloseNotice(id)),
                _ => Err("closeNotice: the id must be a notice id".to_string()),
            },
            "overlay" => number(&a)
                .map(Op::Overlay)
                .ok_or_else(|| "overlay.play: ms must be a number".to_string()),
            // Cut before it is queued: the log keeps no more, and a call may
            // queue many.
            "log" => string(&a)
                .map(|line| Op::Log(cut_chars(line, LOG_LINE_MAX + 1)))
                .ok_or_else(|| "log: not text".to_string()),
            "storage.get" | "storage.remove" | "storage.set" => {
                let Some(key) = string(&a) else {
                    return Ok(Err(format!("{kind}: keys are strings")));
                };
                match kind {
                    "storage.get" => Ok(Op::StorageGet(key)),
                    "storage.remove" => Ok(Op::StorageRemove(key)),
                    _ => match to_json(ctx, b)? {
                        Some(value) => Ok(Op::StorageSet(key, value)),
                        None => Err("storage.set: the value must be JSON".to_string()),
                    },
                }
            }
            "timer.add" => match number(&a) {
                Some(ms) => Ok(Op::TimerAdd {
                    ms,
                    repeat: b.as_ref().and_then(Value::as_bool) == Some(true),
                }),
                None => Err("every/after: ms must be a number".to_string()),
            },
            "timer.cancel" => match number(&a) {
                Some(id) if id >= 1. && id.fract() == 0. && id <= 2f64.powi(53) => {
                    Ok(Op::TimerCancel(id as u64))
                }
                _ => Err("cancel: not a timer id".to_string()),
            },
            "uptime" => Ok(Op::Uptime),
            _ => Err(format!("unknown operation \"{kind}\"")),
        };
        Ok(op)
    }
}

/// `text`'s first `max` characters. One past the log's limit is kept, so
/// the log still marks the line as cut. A cut text is a copy of its own, so
/// the whole one's memory isn't held while it waits.
fn cut_chars(text: String, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => text[..at].to_string(),
        None => text,
    }
}

/// `value` as JSON (`JSON.stringify`); `None` when it has none (undefined,
/// a function).
fn to_json<'js>(
    ctx: &Ctx<'js>,
    value: Option<Value<'js>>,
) -> rquickjs::Result<Option<serde_json::Value>> {
    let Some(value) = value else { return Ok(None) };
    let Some(text) = ctx.json_stringify(value)? else {
        return Ok(None);
    };
    Ok(serde_json::from_str(&text.to_string()?).ok())
}

/// What the bridge reads and changes, owned by the extension's thread.
pub(super) struct Host {
    pub(super) app_start: Instant,
    pub(super) storage: Map<String, serde_json::Value>,
    /// The storage changed since it was last saved.
    pub(super) dirty: bool,
    pub(super) timers: Timers,
    /// The effects of the current call, for the worker to take after it.
    pub(super) effects: Vec<Op>,
    /// Effects past [`OUTPUT_QUEUE`] in this call, dropped.
    pub(super) dropped: usize,
}

impl Host {
    pub(super) fn new(app_start: Instant, storage: Map<String, serde_json::Value>) -> Self {
        Self {
            app_start,
            storage,
            dirty: false,
            timers: Timers::default(),
            effects: Vec::new(),
            dropped: 0,
        }
    }

    fn queue(&mut self, op: Op) {
        if self.effects.len() < OUTPUT_QUEUE {
            self.effects.push(op);
        } else {
            self.dropped += 1;
        }
    }

    /// Runs no JS: the caller may hold the host borrowed.
    fn apply<'js>(&mut self, ctx: &Ctx<'js>, op: Op) -> rquickjs::Result<Value<'js>> {
        let nothing = Value::new_undefined(ctx.clone());
        match op {
            Op::Notify { .. } | Op::CloseNotice(_) | Op::Overlay(_) | Op::Log(_) => {
                self.queue(op);
                Ok(nothing)
            }
            Op::StorageGet(key) => match self.storage.get(&key) {
                Some(value) => ctx.json_parse(value.to_string()),
                None => Ok(nothing),
            },
            Op::StorageSet(key, value) => {
                check_storage_set(&self.storage, &key, &value)
                    .map_err(|e| Exception::throw_range(ctx, &e))?;
                self.storage.insert(key, value);
                self.dirty = true;
                Ok(nothing)
            }
            Op::StorageRemove(key) => {
                self.dirty |= self.storage.remove(&key).is_some();
                Ok(nothing)
            }
            Op::TimerAdd { ms, repeat } => {
                let id = self
                    .timers
                    .add(self.app_start.elapsed(), ms, repeat)
                    .map_err(|e| Exception::throw_range(ctx, &e))?;
                Ok(Value::new_number(ctx.clone(), id as f64))
            }
            Op::TimerCancel(id) => {
                self.timers.cancel(id);
                Ok(nothing)
            }
            Op::Uptime => Ok(Value::new_number(
                ctx.clone(),
                self.app_start.elapsed().as_secs_f64() * 1000.,
            )),
        }
    }
}

/// The bridge: `post(kind, a?, b?)`.
fn bridge<'js>(ctx: &Ctx<'js>, host: Rc<RefCell<Host>>) -> rquickjs::Result<Function<'js>> {
    Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>,
              kind: Value<'js>,
              a: Opt<Value<'js>>,
              b: Opt<Value<'js>>|
              -> rquickjs::Result<Value<'js>> {
            let kind = kind
                .as_string()
                .and_then(|s| s.to_string().ok())
                .unwrap_or_default();
            // Parsing may run the extension's own JS (`toJSON`): the host
            // isn't borrowed until it is done.
            match Op::parse(&ctx, &kind, a.0, b.0)? {
                Ok(op) => host.borrow_mut().apply(&ctx, op),
                Err(problem) if answered(&kind) => Err(Exception::throw_type(&ctx, &problem)),
                Err(problem) => {
                    host.borrow_mut().queue(Op::Log(problem));
                    Ok(Value::new_undefined(ctx))
                }
            }
        },
    )
}

/// How a call into the extension ended.
#[derive(Debug, PartialEq)]
pub(super) enum Ended {
    Done,
    /// It threw (or a promise job did): the message, for the log.
    Threw(String),
    /// Cut off at its CPU deadline.
    Interrupted,
    OutOfMemory,
    /// Cut off because the extension is stopping.
    Stopped,
}

/// A frame's commands and points, checked, or why it was rejected; `None`
/// when the extension draws nothing.
pub(super) type Drawn = Option<Result<(Vec<f64>, Vec<f64>), String>>;

pub(super) struct Engine {
    // Dropped in this order: the saved object, the context, the runtime.
    api: RefCell<Option<Persistent<Object<'static>>>>,
    context: Context,
    _runtime: Runtime,
    /// The thread CPU time past which running JS is cut off.
    deadline: Rc<Cell<Duration>>,
    interrupted: Rc<Cell<bool>>,
    stop: Arc<AtomicBool>,
    pub(super) host: Rc<RefCell<Host>>,
}

impl Engine {
    /// A runtime limited to [`HEAP_BYTES`] and [`STACK_BYTES`], with no
    /// module loader, cut off past [`Engine::arm`]'s deadline or once `stop`
    /// is set.
    pub(super) fn new(host: Host, stop: Arc<AtomicBool>) -> Result<Self, String> {
        let runtime = Runtime::new().map_err(|e| e.to_string())?;
        runtime.set_memory_limit(HEAP_BYTES);
        runtime.set_max_stack_size(STACK_BYTES);
        let deadline = Rc::new(Cell::new(Duration::MAX));
        let interrupted = Rc::new(Cell::new(false));
        let (limit, flag, stopping) = (deadline.clone(), interrupted.clone(), stop.clone());
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let cut = stopping.load(Ordering::Relaxed) || clock::thread_cpu_now() > limit.get();
            if cut {
                flag.set(true);
            }
            cut
        })));
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;
        Ok(Self {
            api: RefCell::new(None),
            context,
            _runtime: runtime,
            deadline,
            interrupted,
            stop,
            host: Rc::new(RefCell::new(host)),
        })
    }

    /// Cut off the next calls once this thread's CPU time passes `deadline`.
    pub(super) fn arm(&self, deadline: Duration) {
        self.deadline.set(deadline);
    }

    /// Runs the kit, the prelude and `main.js` (as a script, in a block so
    /// its names don't clash with the kit's).
    pub(super) fn load(
        &self,
        code: &str,
        settings: &Map<String, serde_json::Value>,
        language: &str,
    ) -> Ended {
        self.run(|ctx| {
            ctx.eval::<(), _>(format!(
                "const __MAX_SHAPES = {MAX_SHAPES}, __MAX_POINTS = {MAX_POINTS};"
            ))?;
            ctx.eval::<(), _>(KIT)?;
            let prelude: Function = ctx.eval(PRELUDE)?;
            let settings =
                ctx.json_parse(serde_json::Value::Object(settings.clone()).to_string())?;
            let api: Object =
                prelude.call((bridge(ctx, self.host.clone())?, settings, language))?;
            *self.api.borrow_mut() = Some(Persistent::save(ctx, api));
            // Opened on the first line, so errors name the file's own lines.
            ctx.eval::<(), _>(format!("{{{code}\n}}"))
        })
    }

    /// Timer `id`'s callback.
    pub(super) fn fire(&self, id: u64) -> Ended {
        self.run(|ctx| {
            self.api(ctx)?
                .get::<_, Function>("fire")?
                .call((id as f64,))
        })
    }

    /// The `name` event's handlers, with `payload`.
    pub(super) fn emit(&self, name: &str, payload: &serde_json::Value) -> Ended {
        self.run(|ctx| {
            let payload = ctx.json_parse(payload.to_string())?;
            self.api(ctx)?
                .get::<_, Function>("emit")?
                .call((name, payload))
        })
    }

    /// New values for `gentle.settings`, and the `settings` event.
    pub(super) fn settings(&self, values: &Map<String, serde_json::Value>) -> Ended {
        self.run(|ctx| {
            let values = ctx.json_parse(serde_json::Value::Object(values.clone()).to_string())?;
            self.api(ctx)?
                .get::<_, Function>("settings")?
                .call((values,))
        })
    }

    /// A new `gentle.language`, and the `language` event.
    pub(super) fn language(&self, code: &str) -> Ended {
        self.run(|ctx| self.api(ctx)?.get::<_, Function>("language")?.call((code,)))
    }

    /// Only the promise jobs left by an earlier call.
    pub(super) fn jobs(&self) -> Ended {
        self.run(|_| Ok(()))
    }

    pub(super) fn jobs_pending(&self) -> bool {
        self._runtime.is_job_pending()
    }

    /// One canvas frame of `size` at `t` seconds, read and checked.
    pub(super) fn draw(&self, size: (f32, f32), t: f64, moving: bool) -> (Ended, Drawn) {
        let mut drawn = None;
        let ended = self.run(|ctx| {
            let api = self.api(ctx)?;
            let count: f64 = api
                .get::<_, Function>("draw")?
                .call((size.0, size.1, t, moving))?;
            if count < 0. {
                return Ok(());
            }
            let pairs: f64 = api.get::<_, Function>("pointCount")?.call(())?;
            let out: TypedArray<f64> = api.get::<_, Function>("out")?.call(())?;
            let points: TypedArray<f64> = api.get::<_, Function>("points")?.call(())?;
            drawn = Some(read_frame(count, &out, pairs, &points));
            Ok(())
        });
        (ended, drawn)
    }

    fn api<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<Object<'js>> {
        let saved = self.api.borrow().clone();
        saved
            .ok_or(rquickjs::Error::Unknown)
            .and_then(|api| api.restore(ctx))
    }

    /// Runs `body`, then the promise jobs it left until none are left or
    /// the deadline cuts them off.
    fn run(&self, body: impl FnOnce(&Ctx<'_>) -> rquickjs::Result<()>) -> Ended {
        self.interrupted.set(false);
        self.context.with(|ctx| {
            let mut ended = match body(&ctx) {
                Ok(()) => Ended::Done,
                Err(err) => self.failed(&ctx, err),
            };
            while matches!(ended, Ended::Done | Ended::Threw(_)) {
                match ctx.drain_jobs() {
                    Ok(()) => break,
                    Err(job) => {
                        let failed = match job.into_value(&ctx) {
                            Ok(value) => self.thrown(value),
                            Err(err) => self.failed(&ctx, err),
                        };
                        if !matches!(failed, Ended::Threw(_)) || ended == Ended::Done {
                            ended = failed;
                        }
                    }
                }
            }
            ended
        })
    }

    fn failed(&self, ctx: &Ctx<'_>, err: rquickjs::Error) -> Ended {
        match err {
            rquickjs::Error::Exception => self.thrown(ctx.catch()),
            rquickjs::Error::Allocation => Ended::OutOfMemory,
            other => self
                .cut()
                .unwrap_or_else(|| Ended::Threw(other.to_string())),
        }
    }

    fn cut(&self) -> Option<Ended> {
        if !self.interrupted.get() {
            None
        } else if self.stop.load(Ordering::Relaxed) {
            Some(Ended::Stopped)
        } else {
            Some(Ended::Interrupted)
        }
    }

    fn thrown(&self, value: Value<'_>) -> Ended {
        if let Some(cut) = self.cut() {
            return cut;
        }
        // QuickJS throws `null` when the heap has no room for the error it
        // meant to throw. A script that throws `null` itself only disables
        // itself.
        if value.is_null() {
            return Ended::OutOfMemory;
        }
        let Some(exception) = value.as_exception() else {
            let text = value
                .get::<Coerced<String>>()
                .map_or_else(|_| "a value that isn't text".to_string(), |s| s.0);
            return Ended::Threw(format!("threw {text}"));
        };
        let message = exception.message().unwrap_or_default();
        // QuickJS's own, uncatchable. A script that throws this message
        // itself only disables itself.
        if message == "out of memory" {
            return Ended::OutOfMemory;
        }
        let name = exception
            .get::<_, Option<Coerced<String>>>("name")
            .ok()
            .flatten()
            .map_or_else(|| "Error".to_string(), |n| n.0);
        let at = exception
            .stack()
            .and_then(|s| s.lines().next().map(|l| format!(" ({})", l.trim())))
            .unwrap_or_default();
        Ended::Threw(format!("{name}: {message}{at}"))
    }
}

/// `count` commands and `pairs` points of a frame the kit left: within
/// [`MAX_SHAPES`] and [`MAX_POINTS`], every command number finite, every
/// point finite or a subpath end (`NaN`, then 0 or 1).
fn read_frame(
    count: f64,
    out: &TypedArray<'_, f64>,
    pairs: f64,
    points: &TypedArray<'_, f64>,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    let whole =
        |n: f64, max: usize| (n >= 0. && n.fract() == 0. && n <= max as f64).then_some(n as usize);
    let count = whole(count, MAX_SHAPES)
        .ok_or_else(|| format!("a frame draws at most {MAX_SHAPES} shapes"))?;
    let pairs = whole(pairs, MAX_POINTS)
        .ok_or_else(|| format!("a frame has at most {MAX_POINTS} path points"))?;
    let commands = copy_f64s(out, count * STRIDE)?;
    let points = copy_f64s(points, pairs * 2)?;
    if commands.len() != count * STRIDE || points.len() != pairs * 2 {
        return Err("the frame's buffers are shorter than its counts".to_string());
    }
    let ends_or_finite =
        points.as_chunks::<2>().0.iter().all(|[x, y]| {
            (x.is_finite() && y.is_finite()) || (x.is_nan() && (*y == 0. || *y == 1.))
        });
    if !commands.iter().all(|n| n.is_finite()) || !ends_or_finite {
        return Err("a frame's numbers must be finite".to_string());
    }
    Ok((commands, points))
}
