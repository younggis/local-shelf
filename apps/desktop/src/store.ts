import { reactive } from "vue";

import {
  api,
  errorMessage,
  onIndexProgress,
  onMaintenanceDone,
  onMaintenanceError,
  onScanProgress,
} from "./api";
import type { Bootstrap, RuntimeStatus, ScanProgress } from "./types";

export const store = reactive({
  bootstrap: null as Bootstrap | null,
  runtime: null as RuntimeStatus | null,
  loading: true,
  error: "",
  progress: null as ScanProgress | null,
  lastIndexEvent: null as { pending?: number; extracted?: number; failed?: number } | null,
  toast: "" as string,
  toastKind: "info" as "info" | "error" | "success",
});

let toastTimer: number | undefined;

export function notify(message: string, kind: "info" | "error" | "success" = "info") {
  store.toast = message;
  store.toastKind = kind;
  if (toastTimer) window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    store.toast = "";
  }, 4200);
}

export async function refreshBootstrap() {
  try {
    store.bootstrap = await api.bootstrap();
    store.error = "";
  } catch (error) {
    store.error = errorMessage(error);
  } finally {
    store.loading = false;
  }
}

export async function refreshRuntime() {
  try {
    store.runtime = await api.runtimeStatus();
    store.progress = store.runtime.progress;
    if (store.bootstrap) {
      store.bootstrap.status = store.runtime.status;
      store.bootstrap.lastScan = store.runtime.lastScan;
    }
  } catch (error) {
    // Runtime polling failures are transient; keep the last known snapshot.
    if (!store.error) store.error = errorMessage(error);
  }
}

let polling = false;

function schedulePoll(delay: number) {
  window.setTimeout(async () => {
    if (polling) return;
    polling = true;
    try {
      await refreshRuntime();
    } finally {
      polling = false;
      const running = store.runtime?.running ?? false;
      schedulePoll(running ? 1200 : 4000);
    }
  }, delay);
}

export async function initStore() {
  await onScanProgress((progress) => {
    store.progress = progress;
  });
  await onIndexProgress((payload) => {
    store.lastIndexEvent = payload as { pending?: number; extracted?: number; failed?: number };
  });
  await onMaintenanceDone(async () => {
    store.progress = null;
    await refreshBootstrap();
    await refreshRuntime();
    notify("索引更新完成", "success");
  });
  await onMaintenanceError((error) => {
    const payload = error as { message?: string };
    notify(`更新失败：${payload?.message ?? "未知错误"}`, "error");
  });
  await refreshBootstrap();
  await refreshRuntime();
  schedulePoll(1500);
}
