// Types mirrored from the Rust IPC structs (serde camelCase).

export type Confidence = "verified" | "candidate";
export type SourceState =
  | "pending"
  | "scanning"
  | "online"
  | "partial"
  | "offline"
  | "disabled";
export type SourceKind = "known_folder" | "app_rule" | "migration_candidate" | "manual" | "volume";
export type ScheduleMode = "daily" | "idle" | "manual";
export type MatchKind = "file_name" | "path" | "body" | "ocr";
export type SearchNotice =
  | "name_only_short_query"
  | "body_index_unavailable"
  | "semantic_unavailable"
  | "semantic_timeout";

export interface Source {
  id: number;
  ruleId: string;
  ruleVersion: number;
  label: string;
  kind: SourceKind;
  appIds: string[];
  rootKey: string;
  displayPath: string;
  enabled: boolean;
  confidence: Confidence;
  evidence: string[];
  state: SourceState;
  lastSuccessScan: string | null;
  fileCount: number;
  docCount: number;
  /** Only documents and images are indexed under this root. */
  wholeDrive: boolean;
  /** Images under this source are OCR'd. */
  ocrImages: boolean;
}

export interface DataDirInfo {
  dataDir: string;
  dbPath: string;
  defaultDir: string;
  dbBytes: number;
}

export interface ChatSource {
  id: number;
  platform: string;
  account: string;
  exportPath: string;
  messageCount: number;
  importedAt: string | null;
}

export interface ChatHit {
  messageId: number;
  sourceId: number;
  platform: string;
  exportPath: string;
  conversationId: string;
  conversationName: string | null;
  senderName: string | null;
  sentAt: number | null;
  kind: string;
  snippet: string;
}

export interface ChatSearchPage {
  hits: ChatHit[];
  totalHits: number;
  tookMs: number;
}

export interface ChatStatus {
  exportDir: string;
  enabled: boolean;
  consented: boolean;
  messageCount: number;
  sources: ChatSource[];
}

export interface ImportReport {
  filesSeen: number;
  filesImported: number;
  filesSkipped: number;
  messages: number;
  failed: number;
  tookMs: number;
  details: string[];
}

export interface HitSource {
  id: number;
  label: string;
}

export interface SearchHit {
  pathId: number;
  name: string;
  displayPath: string;
  parentPath: string;
  ext: string;
  size: number;
  mtimeNs: number;
  sources: HitSource[];
  snippet: string | null;
  locator: Record<string, unknown> | null;
  matchKinds: MatchKind[];
  score: number;
  indexState: string;
  isCloudPlaceholder: boolean;
}

export interface SearchPage {
  hits: SearchHit[];
  nextCursor: string | null;
  notices: SearchNotice[];
  tookMs: number;
  scannedRows: number;
  totalHits: number;
}

export interface SearchRequest {
  q: string;
  sourceIds?: number[];
  formats?: string[];
  modifiedAfter?: number | null;
  modifiedBefore?: number | null;
  mode?: "keyword" | "hybrid" | "ask";
  cursor?: string | null;
  limit?: number | null;
}

export interface IndexStatus {
  fileCount: number;
  contentCount: number;
  chunkCount: number;
  pendingJobs: number;
  failedJobs: number;
  sourceCount: number;
  enabledSourceCount: number;
  placeholderCount: number;
  dbBytes: number;
  lastScanFinishedAt: string | null;
  lastScanState: string | null;
  workerReady: boolean;
  ocrReady: boolean;
  pdfReady: boolean;
}

export interface ScanStatus {
  scanId: number;
  trigger: string;
  state: "queued" | "running" | "completed" | "failed" | "cancelled";
  phase: string;
  startedAt: string | null;
  finishedAt: string | null;
  processed: number;
  discovered: number;
  errorCount: number;
  errorSummary: string | null;
  sourceIds: number[];
}

export interface ScanProgress {
  scanId: number;
  phase: string;
  processed: number;
  discovered: number;
  errorCount: number;
  currentRoot: string;
  currentSource: string;
}

export interface JobCounts {
  queued: number;
  running: number;
  done: number;
  failed: number;
  cancelled: number;
}

export interface RuntimeStatus {
  running: boolean;
  progress: ScanProgress | null;
  lastScan: ScanStatus | null;
  status: IndexStatus;
  jobs: JobCounts;
}

export type ModelProvider = "ollama" | "openai";

export interface Settings {
  scheduleMode: ScheduleMode;
  dailyTime: string;
  idleSeconds: number;
  runOnStartup: boolean;
  keepInTray: boolean;
  extractConcurrency: number;
  ocrEnabled: boolean;
  embeddingEnabled: boolean;
  chatEnabled: boolean;
  ollamaBaseUrl: string;
  modelProvider: ModelProvider;
  openaiBaseUrl: string;
  openaiApiKey: string;
  embeddingModel: string;
  chatModel: string;
  embeddingDims: number;
  autoScanDrives: boolean;
  chatImportConsented: boolean;
  chatImportEnabled: boolean;
  chatImportDir: string;
  maxFileBytes: number;
}

export interface RuleReport {
  ruleId: string;
  label: string;
  status:
    | "matched"
    | "app_absent"
    | "path_missing"
    | "signature_mismatch"
    | "unreadable";
  detail: string;
  candidates: string[];
}

export interface KnownFolder {
  id: string;
  label: string;
  path: string;
}

export interface Capabilities {
  pdfReady: boolean;
  pdfDetail: string;
  ocrReady: boolean;
  ocrDetail: string;
  extractionMode: "sidecar" | "in_process";
  fts5: boolean;
  trigram: boolean;
  sqliteVersion: string;
}

export interface Bootstrap {
  version: string;
  os: string;
  dataDir: string;
  dbPath: string;
  settings: Settings;
  sources: Source[];
  status: IndexStatus;
  lastScan: ScanStatus | null;
  capabilities: Capabilities;
  rules: RuleReport[];
  knownFolders: KnownFolder[];
  paths: Record<string, string | null>;
}

export interface SemanticCoverage {
  profile: string | null;
  vectors: number;
  chunks: number;
  chunkLimit: number;
  complete: boolean;
}

export interface ModelStatus {
  embeddingEnabled: boolean;
  chatEnabled: boolean;
  provider: string;
  reachable: boolean;
  detail: string;
  models: string[];
  coverage: SemanticCoverage | null;
}

export interface ModelTestResult {
  reachable: boolean;
  detail: string;
  models: string[];
  embeddingOk: boolean;
  embeddingDims: number | null;
  declaredDims: number;
  chatOk: boolean;
}

export interface Evidence {
  id: string;
  pathId: number;
  name: string;
  displayPath: string;
  snippet: string;
  locator: Record<string, unknown> | null;
  sources: string[];
}

export interface Answer {
  text: string;
  evidence: Evidence[];
  degraded: boolean;
  uncited: boolean;
  invalidCitations: string[];
  tookMs: number;
  provider: string;
}

export interface EmbedReport {
  profileId: number;
  profile: string;
  embedded: number;
  failed: number;
  remaining: number;
  cancelled: boolean;
  tookMs: number;
}

export interface CoreErrorPayload {
  kind: string;
  message: string;
  detail?: string | null;
  retryable?: boolean;
}
