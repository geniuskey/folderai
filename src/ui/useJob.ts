import { useEffect, useRef, useState } from "preact/hooks";
import { api } from "../api";
import type { Status } from "../api";
import { fail } from "../store";

type Running = { job: number; status: Status | null; stopping: boolean };

/** Runs one job at a time. The view owns its progress and cancellation. */
export function useJob() {
  const [running, setRunning] = useState<Running | null>(null);
  const live = useRef(true);
  const job = useRef<number | null>(null);
  const pending = useRef(false);
  useEffect(() => () => {
    live.current = false;
    if (job.current !== null) void api.jobCancel(job.current).catch(() => {});
  }, []);

  const run = async <T,>(work: (job: number) => Promise<T>): Promise<T | undefined> => {
    if (!live.current || pending.current) return undefined;
    pending.current = true;
    let timer: number | undefined;
    try {
      const id = await api.agentStart();
      if (!live.current) return undefined;
      job.current = id;
      setRunning({ job: id, status: null, stopping: false });
      timer = window.setInterval(() => {
        void api.jobStatus(id).then((status) => {
          if (live.current && status) setRunning((r) => (r?.job === id ? { ...r, status } : r));
        }, () => {});
      }, 300);
      const done = await work(id);
      return live.current ? done : undefined;
    } finally {
      clearInterval(timer);
      job.current = null;
      pending.current = false;
      if (live.current) setRunning(null);
    }
  };
  const stop = () => {
    if (!running) return;
    setRunning({ ...running, stopping: true });
    void api.jobCancel(running.job).catch(fail);
  };
  return { running, run, stop, live };
}
