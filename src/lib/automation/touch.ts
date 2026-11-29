import type { AutomationTarget, TouchReply } from "../ipc/types";
import { targetKey } from "./targets";

/**
 * Routes a control's changes while the transport plays: to `automation_touch` (which overrides
 * the lane and records), or, when that answers that nothing records, to the ordinary edit. A
 * control that reports only values (a slider) gets a `begin` on its first change and an `end`
 * once it has been still for `releaseMs`.
 */

export type TouchPhase = "begin" | "move" | "end";

export interface TouchApi {
  touch(target: AutomationTarget, phase: TouchPhase, value: number | null): Promise<TouchReply>;
}

export interface Timers {
  set(callback: () => void, ms: number): unknown;
  clear(handle: unknown): void;
}

const browserTimers: Timers = {
  set: (callback, ms) => setTimeout(callback, ms),
  clear: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
};

/** How long a value-only control stays touched after its last change. */
export const RELEASE_MS = 400;

export class TouchRouter {
  private readonly held = new Map<string, { target: AutomationTarget; timer: unknown }>();

  constructor(
    private readonly api: TouchApi,
    private readonly timers: Timers = browserTimers,
    private readonly releaseMs = RELEASE_MS,
  ) {}

  /**
   * A new value for `target`. `recording` says whether the UI expects it to record (the
   * transport plays and the strip's mode records); if so it goes to `automation_touch`, and
   * `fallback` runs only when the backend did not record it. Otherwise `fallback` runs at once.
   */
  async change(
    target: AutomationTarget,
    value: number,
    recording: boolean,
    fallback: () => Promise<void>,
  ): Promise<void> {
    if (!recording) {
      await fallback();
      return;
    }
    const key = targetKey(target);
    const held = this.held.get(key);
    const phase: TouchPhase = held ? "move" : "begin";
    if (held) this.timers.clear(held.timer);
    const timer = this.timers.set(() => void this.release(target), this.releaseMs);
    this.held.set(key, { target, timer });
    const reply = await this.api.touch(target, phase, value);
    if (!reply.recording) {
      this.forget(key);
      await fallback();
    }
  }

  /** Lets go of `target` now (a control that knows when it is released calls this). */
  async release(target: AutomationTarget): Promise<void> {
    const key = targetKey(target);
    if (!this.held.has(key)) return;
    this.forget(key);
    await this.api.touch(target, "end", null);
  }

  /** Whether `target` is held. */
  isHeld(target: AutomationTarget): boolean {
    return this.held.has(targetKey(target));
  }

  private forget(key: string) {
    const held = this.held.get(key);
    if (held) this.timers.clear(held.timer);
    this.held.delete(key);
  }
}
