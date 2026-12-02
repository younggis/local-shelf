import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  Answer,
  Bootstrap,
  CoreErrorPayload,
  ChatSearchPage,
  ChatStatus,
  DataDirInfo,
  ImportReport,
  EmbedReport,
  IndexStatus,
  ModelStatus,
  ModelTestResult,
  RuntimeStatus,
  ScanProgress,
  SearchPage,
  SearchRequest,
  SemanticCoverage,
  Settings,
  Source,
  RuleReport,
} from "./types";

export const api = {
  bootstrap: () => invoke<Bootstrap>("get_bootstrap"),
  search: (request: SearchRequest) => invoke<SearchPage>("search_documents", { request }),
  listSources: () => invoke<Source[]>("list_sources"),
  setSourceEnabled: (id: number, enabled: boolean) =>
    invoke<void>("set_source_enabled", { id, enabled }),
  addSource: (path: string, label?: string, wholeDrive = false, ocrImages?: boolean) =>
    invoke<Source>("add_source", {
      request: { path, label, wholeDrive, ocrImages },
    }),
  setSourceOcr: (id: number, enabled: boolean) =>
    invoke<boolean>("set_source_ocr", { id, enabled }),
  dataDir: () => invoke<DataDirInfo>("get_data_dir"),
  moveIndexDir: (target: string) => invoke<string>("move_index_dir", { target }),
  chatStatus: () => invoke<ChatStatus>("chat_status"),
  importChat: () => invoke<ImportReport>("import_chat"),
  searchChat: (request: {
    q: string;
    conversation?: string | null;
    sourceId?: number | null;
    limit?: number;
    offset?: number;
  }) => invoke<ChatSearchPage>("search_chat", { request }),
  removeChatSource: (id: number) => invoke<void>("remove_chat_source", { id }),
  revealChatSource: (id: number) => invoke<void>("reveal_chat_source", { id }),
  setChatImport: (consented: boolean, enabled: boolean, dir?: string) =>
    invoke<void>("set_chat_import", { consented, enabled, dir: dir ?? null }),
  removeSource: (id: number) => invoke<void>("remove_source", { id }),
  requestScan: (sourceIds?: number[]) =>
    invoke<boolean>("request_scan", { sourceIds: sourceIds ?? null }),
  cancelScan: () => invoke<boolean>("cancel_scan"),
  runtimeStatus: () => invoke<RuntimeStatus>("get_runtime_status"),
  indexStatus: () => invoke<IndexStatus>("get_index_status"),
  openFile: (pathId: number) => invoke<void>("open_file", { pathId }),
  revealFile: (pathId: number) => invoke<void>("reveal_file", { pathId }),
  getSettings: () => invoke<Settings>("get_settings"),
  setSettings: (settings: Settings) => invoke<void>("set_settings", { settings }),
  rebuildIndex: () => invoke<boolean>("rebuild_index"),
  clearIndex: () => invoke<void>("clear_index"),
  ruleReports: () => invoke<RuleReport[]>("get_rule_reports"),
  refreshRules: () => invoke<Source[]>("refresh_rules"),
  setAutostart: (enabled: boolean) => invoke<void>("set_autostart", { enabled }),
  modelStatus: () => invoke<ModelStatus>("get_model_status"),
  testModel: () => invoke<ModelTestResult>("test_model"),
  ask: (question: string, sourceIds?: number[]) =>
    invoke<Answer>("ask", { request: { question, sourceIds: sourceIds ?? [] } }),
  cancelAnswer: () => invoke<boolean>("cancel_answer"),
  buildEmbeddings: () => invoke<EmbedReport>("build_embeddings"),
  semanticCoverage: () => invoke<SemanticCoverage>("semantic_coverage"),
  showMainWindow: () => invoke<void>("show_main_window"),
};

export function onScanProgress(handler: (progress: ScanProgress) => void): Promise<UnlistenFn> {
  return listen<ScanProgress>("scan://progress", (event) => handler(event.payload));
}

export function onMaintenanceDone(handler: (summary: unknown) => void): Promise<UnlistenFn> {
  return listen("maintenance://done", (event) => handler(event.payload));
}

export function onMaintenanceError(handler: (error: unknown) => void): Promise<UnlistenFn> {
  return listen("maintenance://error", (event) => handler(event.payload));
}

export function onIndexProgress(handler: (payload: unknown) => void): Promise<UnlistenFn> {
  return listen("index://progress", (event) => handler(event.payload));
}

/** Normalize a rejected IPC call into a readable message. */
export function errorMessage(error: unknown): string {
  if (!error) return "未知错误";
  if (typeof error === "string") return error;
  const payload = error as CoreErrorPayload;
  if (payload && typeof payload.message === "string") {
    return payload.detail ? `${payload.message}（${payload.detail}）` : payload.message;
  }
  if (error instanceof Error) return error.message;
  return String(error);
}
