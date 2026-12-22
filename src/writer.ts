type Job = { run: () => Promise<void>; settled: () => void };

/**
 * Schreibbefehle eines Monitors: höchstens einer gleichzeitig. Wartet für ein
 * Steuerelement schon ein Wert, ersetzt ihn der neuere. Der letzte kommt immer an.
 */
export class MonitorWriter {
  private readonly pending = new Map<string, Job>();
  private current: string | null = null;

  submit(key: string, run: Job["run"], settled: Job["settled"]): void {
    this.pending.set(key, { run, settled });
    if (this.current === null) void this.drain();
  }

  /** Läuft oder wartet für dieses Steuerelement noch ein Befehl? */
  busy(key: string): boolean {
    return this.current === key || this.pending.has(key);
  }

  private async drain(): Promise<void> {
    for (;;) {
      const next = this.pending.entries().next();
      if (next.done) return;
      const [key, job] = next.value;
      this.pending.delete(key);
      this.current = key;
      try {
        await job.run();
      } catch (error) {
        console.error(error);
      }
      this.current = null;
      job.settled();
      // `settled` darf selbst einen neuen Befehl gestartet haben.
      if (this.current !== null) return;
    }
  }
}
