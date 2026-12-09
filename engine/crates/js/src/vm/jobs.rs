//! The job queue (ECMA-262 9.5, HTML's microtask queue).
//!
//! One FIFO queue per agent. Promise reactions (27.2.2.1
//! NewPromiseReactionJob), thenable resolutions (27.2.2.2
//! NewPromiseResolveThenableJob), the continuations of `await` (a reaction
//! whose handler is the suspended frame of an async function) and
//! microtasks the host queues (`queueMicrotask`) are appended to it. The
//! host drains it at its microtask checkpoints with [`Cx::run_jobs`].
//!
//! Every value of a queued job is a root of the collector. The queue's
//! memory counts against the heap limit, so a script that queues jobs
//! without end is stopped like one that allocates without end; each job
//! run costs one unit of the budget, so a script that never stops queueing
//! new jobs from its jobs is stopped by the budget or the deadline. A
//! termination empties the queue: a stopped page runs nothing more.

use super::{Cx, Failure, JsResult, Termination, Thrown};
use crate::builtins::promise::Capability;
use crate::heap::{Kind, ResumeKind};
use crate::value::Value;

/// What a job does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum JobKind {
    /// A fulfill reaction: `values` = capability promise, resolve, reject,
    /// handler, argument.
    Fulfill,
    /// A reject reaction, laid out the same way.
    Reject,
    /// `values` = promise to resolve, thenable, its `then`.
    Thenable,
    /// A host microtask: `values` = callback, list of arguments.
    Callback,
    /// 9.10.4.1 HostEnqueueFinalizationRegistryCleanupJob: `values` =
    /// the `FinalizationRegistry` whose held values wait.
    Cleanup,
}

/// One pending job.
#[derive(Clone, Copy)]
pub(crate) struct Job {
    pub kind: JobKind,
    /// The realm the job runs in (the handler's).
    pub realm: u32,
    pub values: [Value; 5],
}

/// What a queued job is charged against the heap limit.
const JOB_BYTES: usize = 64;

impl Cx<'_> {
    /// Appends a job to the queue.
    pub(crate) fn enqueue_job(
        &mut self,
        kind: JobKind,
        values: [Value; 5],
        realm: u32,
    ) -> JsResult<()> {
        if !self.agent.heap.reserve_outside(JOB_BYTES) || self.agent.jobs.try_reserve(1).is_err() {
            return Err(self.terminate(Termination::OutOfMemory));
        }
        self.agent.heap.job_bytes += JOB_BYTES;
        self.agent.jobs.push_back(Job {
            kind,
            realm,
            values,
        });
        Ok(())
    }

    /// Is there a job waiting?
    pub fn has_pending_jobs(&self) -> bool {
        !self.agent.jobs.is_empty()
    }

    /// Number of jobs waiting.
    pub fn pending_jobs(&self) -> usize {
        self.agent.jobs.len()
    }

    /// Drops every pending job.
    pub fn clear_jobs(&mut self) {
        self.agent.jobs.clear();
        self.agent.heap.job_bytes = 0;
    }

    /// Queues a call of `callback` with `args` as a microtask (for the
    /// host's `queueMicrotask`). Throws a `TypeError` if `callback` is not
    /// callable.
    pub fn enqueue_microtask(&mut self, callback: Value, args: &[Value]) -> JsResult<()> {
        if !self.is_callable(callback) {
            return Err(self.type_error("The microtask callback is not a function"));
        }
        let list = Value::object(self.new_list(args));
        let realm = self.agent.realm;
        let none = Value::UNDEFINED;
        self.enqueue_job(JobKind::Callback, [callback, list, none, none, none], realm)
    }

    /// Runs the oldest pending job. `Ok(false)`: there was none. An
    /// exception a job does not handle (a microtask callback that throws, a
    /// resolve function of a promise subclass that throws) is returned and
    /// the remaining jobs stay queued; a termination empties the queue.
    pub fn run_next_job(&mut self) -> Result<bool, Failure> {
        let Some(job) = self.agent.jobs.pop_front() else {
            return Ok(false);
        };
        self.agent.heap.job_bytes = self.agent.heap.job_bytes.saturating_sub(JOB_BYTES);
        let mark = self.roots_mark();
        for value in job.values {
            self.root(value);
        }
        let saved_realm = self.agent.realm;
        if (job.realm as usize) < self.agent.realms.len() {
            self.agent.realm = job.realm;
        }
        // A job costs one unit of the budget, and between two jobs nothing
        // but the queue (and the job's own values, rooted above) is alive.
        self.agent.budget -= 1;
        let result = if self.agent.budget <= 0 || self.agent.heap.gc_pending {
            self.safepoint()
        } else {
            Ok(())
        };
        let result = result.and_then(|()| self.run_job(job));
        self.agent.realm = saved_realm;
        self.reset_roots(mark);
        match self.finish(result) {
            Ok(()) => Ok(true),
            Err(Failure::Terminated(why)) => {
                self.clear_jobs();
                Err(Failure::Terminated(why))
            }
            Err(failure) => Err(failure),
        }
    }

    /// Runs jobs, oldest first, until the queue is empty (a microtask
    /// checkpoint). Jobs queued meanwhile run too.
    pub fn run_jobs(&mut self) -> Result<(), Failure> {
        while self.run_next_job()? {}
        Ok(())
    }

    fn run_job(&mut self, job: Job) -> JsResult<()> {
        let [first, second, third, fourth, fifth] = job.values;
        match job.kind {
            JobKind::Fulfill | JobKind::Reject => {
                let fulfill = job.kind == JobKind::Fulfill;
                let handler = fourth;
                let argument = fifth;
                // The continuation of an `await`.
                if let Some(h) = handler.as_object()
                    && self.agent.heap.kind(h) == Kind::Generator
                {
                    let how = if fulfill {
                        ResumeKind::Next
                    } else {
                        ResumeKind::Throw
                    };
                    return self.resume_async(h, how, argument);
                }
                // 27.2.2.1 NewPromiseReactionJob.
                let (ok, value) = if handler.is_undefined() {
                    (fulfill, argument)
                } else {
                    match self.call(handler, Value::UNDEFINED, &[argument]) {
                        Ok(value) => (true, value),
                        Err(Thrown::Exception) => (false, self.take_exception()),
                        Err(Thrown::Terminate) => return Err(Thrown::Terminate),
                    }
                };
                if first.is_undefined() {
                    if ok {
                        return Ok(());
                    }
                    return Err(self.throw(value));
                }
                self.root(value);
                let capability = Capability {
                    promise: first,
                    resolve: second,
                    reject: third,
                };
                if ok {
                    self.capability_resolve(&capability, value)
                } else {
                    self.capability_reject(&capability, value)
                }
            }
            JobKind::Thenable => {
                // 27.2.2.2 NewPromiseResolveThenableJob.
                let Some(promise) = first.as_object() else {
                    return Ok(());
                };
                let (resolve, reject) = self.create_resolving_functions(promise, None);
                self.root(resolve);
                self.root(reject);
                match self.call(third, second, &[resolve, reject]) {
                    Ok(_) => Ok(()),
                    Err(Thrown::Exception) => {
                        let error = self.take_exception();
                        self.call(reject, Value::UNDEFINED, &[error]).map(|_| ())
                    }
                    Err(Thrown::Terminate) => Err(Thrown::Terminate),
                }
            }
            JobKind::Callback => {
                let args = self.list_values(second);
                self.call(first, Value::UNDEFINED, &args).map(|_| ())
            }
            JobKind::Cleanup => {
                // 9.13 CleanupFinalizationRegistry.
                let Some(registry) = first.as_object() else {
                    return Ok(());
                };
                let Some(id) = self.agent.heap.registry_id(registry) else {
                    return Ok(());
                };
                if let Some(r) = self.agent.heap.registry(id) {
                    r.queued = false;
                }
                let callback = self.agent.heap.slot(registry, 1);
                while let Some(held) = self.agent.heap.registry_take_pending(id) {
                    self.call(callback, Value::UNDEFINED, &[held])?;
                }
                Ok(())
            }
        }
    }
}
