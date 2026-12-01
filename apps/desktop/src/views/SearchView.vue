<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";

import AppIcon from "../components/AppIcon.vue";
import { api, errorMessage } from "../api";
import { notify, store } from "../store";
import type { SearchHit, SearchNotice, SearchRequest } from "../types";

const emit = defineEmits<{ (event: "navigate", view: string): void }>();

const FORMAT_GROUPS: Record<string, string[]> = {
  文档: ["txt", "md", "markdown", "docx", "docm", "rtf"],
  表格: ["xlsx", "xlsm", "csv", "tsv", "ods", "xls"],
  演示: ["pptx", "pptm", "ppt"],
  PDF: ["pdf"],
  图片: ["png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff"],
};

const DATE_RANGES: Record<string, number | null> = {
  "全部时间": null,
  "近 7 天": 7,
  "近 30 天": 30,
  "近一年": 365,
};

const query = ref("");
const hits = ref<SearchHit[]>([]);
const notices = ref<SearchNotice[]>([]);
const loading = ref(false);
const searched = ref(false);
const total = ref(0);
const took = ref(0);
const cursor = ref<string | null>(null);
const selected = ref(-1);
const selectedSources = ref<number[]>([]);
const formatGroup = ref("全部");
const dateRange = ref("全部时间");
const searchMode = ref<"keyword" | "hybrid">("keyword");
const inputRef = ref<HTMLInputElement | null>(null);

const enabledSources = computed(() =>
  (store.bootstrap?.sources ?? []).filter((source) => source.enabled),
);

const scanning = computed(() => store.runtime?.running ?? false);
const scanningLabel = computed(() => {
  const progress = store.progress;
  if (!progress) return "正在扫描…";
  return `${progress.currentSource || "扫描中"} · 已处理 ${progress.processed.toLocaleString("zh-CN")} 个文件`;
});

const noticeText: Record<SearchNotice, string> = {
  name_only_short_query: "单字查询只匹配文件名；输入两个字以上可以搜索正文和图片文字。",
  body_index_unavailable: "正文索引暂时不可用，当前只显示文件名结果。",
  semantic_unavailable: "未启用语义检索，当前显示关键词结果。",
  semantic_timeout: "语义检索超时，已回退到关键词结果。",
};

function modifiedAfter(): number | null {
  const days = DATE_RANGES[dateRange.value];
  if (!days) return null;
  return (Date.now() - days * 24 * 3600 * 1000) * 1_000_000;
}

function buildRequest(nextCursor: string | null): SearchRequest {
  return {
    q: query.value.trim(),
    sourceIds: selectedSources.value,
    formats: FORMAT_GROUPS[formatGroup.value] ?? [],
    modifiedAfter: modifiedAfter(),
    mode: searchMode.value,
    cursor: nextCursor,
    limit: 30,
  };
}

let debounce: number | undefined;

async function runSearch(reset: boolean) {
  const text = query.value.trim();
  if (!text) {
    hits.value = [];
    searched.value = false;
    notices.value = [];
    total.value = 0;
    cursor.value = null;
    return;
  }
  loading.value = true;
  try {
    const page = await api.search(buildRequest(reset ? null : cursor.value));
    hits.value = reset ? page.hits : [...hits.value, ...page.hits];
    notices.value = page.notices;
    total.value = page.totalHits;
    took.value = page.tookMs;
    cursor.value = page.nextCursor;
    searched.value = true;
    if (reset) selected.value = page.hits.length > 0 ? 0 : -1;
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    loading.value = false;
  }
}

watch(query, () => {
  if (debounce) window.clearTimeout(debounce);
  debounce = window.setTimeout(() => {
    void runSearch(true);
  }, 220);
});

watch(
  [formatGroup, dateRange, selectedSources, searchMode],
  () => {
    if (searched.value || query.value.trim()) void runSearch(true);
  },
  { deep: true },
);

function toggleSource(id: number) {
  const index = selectedSources.value.indexOf(id);
  if (index >= 0) selectedSources.value.splice(index, 1);
  else selectedSources.value.push(id);
}

function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/g, (char) => {
    const map: Record<string, string> = {
      "&": "&amp;",
      "<": "&lt;",
      ">": "&gt;",
      '"': "&quot;",
      "'": "&#39;",
    };
    return map[char] ?? char;
  });
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function highlight(value: string | null | undefined): string {
  if (!value) return "";
  const safe = escapeHtml(value);
  const terms = query.value
    .trim()
    .split(/[\s,，;；、]+/)
    .filter((term) => term.length > 0)
    .sort((left, right) => right.length - left.length);
  if (terms.length === 0) return safe;
  const pattern = new RegExp(`(${terms.map(escapeRegExp).join("|")})`, "gi");
  return safe.replace(pattern, "<mark>$1</mark>");
}

function badgeClass(hit: SearchHit): string {
  return ["file-badge", hit.ext].join(" ");
}

function formatTime(mtimeNs: number): string {
  const date = new Date(mtimeNs / 1_000_000);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleString("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

function locatorText(hit: SearchHit): string {
  const locator = hit.locator as Record<string, unknown> | null;
  if (!locator) return "";
  if (typeof locator.page === "number") return `第 ${locator.page} 页`;
  if (typeof locator.slide === "number") return `幻灯片 ${locator.slide}`;
  if (typeof locator.sheet === "string") return `工作表 ${locator.sheet}`;
  if (typeof locator.line === "number") return `第 ${locator.line} 行`;
  if (typeof locator.paragraph === "number") return `第 ${locator.paragraph} 段`;
  return "";
}

function matchLabel(kind: string): string {
  switch (kind) {
    case "file_name":
      return "文件名";
    case "path":
      return "路径";
    case "body":
      return "正文";
    case "ocr":
      return "图片文字";
    default:
      return kind;
  }
}

async function open(hit: SearchHit) {
  try {
    await api.openFile(hit.pathId);
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function reveal(hit: SearchHit) {
  try {
    await api.revealFile(hit.pathId);
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === "ArrowDown") {
    event.preventDefault();
    selected.value = Math.min(hits.value.length - 1, selected.value + 1);
  } else if (event.key === "ArrowUp") {
    event.preventDefault();
    selected.value = Math.max(0, selected.value - 1);
  } else if (event.key === "Enter") {
    if (selected.value >= 0 && hits.value[selected.value]) {
      void open(hits.value[selected.value]);
    } else {
      void runSearch(true);
    }
  }
}

onMounted(() => {
  inputRef.value?.focus();
});
</script>

<template>
  <div>
    <div class="page-header">
      <div>
        <h1 class="page-title">搜索本地资料</h1>
        <p class="page-subtitle">文件名、正文与图片文字一次搜到，双击即可打开原件。</p>
      </div>
      <div class="row small muted">
        <span v-if="store.bootstrap">
          {{ store.bootstrap.status.fileCount.toLocaleString("zh-CN") }} 个文件 ·
          {{ store.bootstrap.status.chunkCount.toLocaleString("zh-CN") }} 个片段
        </span>
      </div>
    </div>

    <div class="search-box">
      <AppIcon name="search" :size="19" />
      <input
        ref="inputRef"
        v-model="query"
        type="search"
        placeholder="搜索文件名、正文、图片文字，例如：报价单"
        spellcheck="false"
        @keydown="onKeydown"
      />
      <span v-if="loading" class="spinner dark" />
      <span class="kbd">Enter</span>
    </div>

    <div class="toolbar">
      <span class="muted small">格式</span>
      <button
        v-for="group in ['全部', ...Object.keys(FORMAT_GROUPS)]"
        :key="group"
        class="chip clickable"
        :class="{ selected: formatGroup === group }"
        @click="formatGroup = group"
      >
        {{ group }}
      </button>
      <span style="width: 10px" />
      <span class="muted small">时间</span>
      <select v-model="dateRange" class="input" style="padding: 4px 8px; font-size: 12px">
        <option v-for="(_, label) in DATE_RANGES" :key="label" :value="label">{{ label }}</option>
      </select>
      <span style="width: 10px" />
      <span class="muted small">模式</span>
      <button
        class="chip clickable"
        :class="{ selected: searchMode === 'keyword' }"
        @click="searchMode = 'keyword'"
      >
        关键词
      </button>
      <button
        class="chip clickable"
        :class="{ selected: searchMode === 'hybrid' }"
        title="需要先在「模型与问答」中启用语义检索"
        @click="searchMode = 'hybrid'"
      >
        混合
      </button>
    </div>

    <div v-if="enabledSources.length > 1" class="toolbar">
      <span class="muted small">来源</span>
      <button
        v-for="source in enabledSources"
        :key="source.id"
        class="chip clickable"
        :class="{ selected: selectedSources.includes(source.id) }"
        :title="source.displayPath"
        @click="toggleSource(source.id)"
      >
        {{ source.label }}
      </button>
      <button v-if="selectedSources.length" class="btn ghost small" @click="selectedSources = []">
        清除选择
      </button>
    </div>

    <div v-if="scanning" class="banner" style="margin-top: 14px; display: flex; gap: 10px; align-items: center">
      <span class="spinner dark" />
      <span>{{ scanningLabel }}，结果会随着扫描逐步出现。</span>
      <button class="btn small ghost" style="margin-left: auto" @click="emit('navigate', 'update')">
        查看进度
      </button>
    </div>

    <div v-for="notice in notices" :key="notice" class="banner warn" style="margin-top: 10px">
      {{ noticeText[notice] ?? notice }}
    </div>

    <div v-if="searched" class="row between" style="margin-top: 16px">
      <span class="muted small">
        找到 {{ total.toLocaleString("zh-CN") }} 个结果 · 用时 {{ took }} ms
      </span>
      <span v-if="cursor" class="muted small">仅显示前 {{ hits.length }} 条</span>
    </div>

    <div v-if="hits.length" class="result-list">
      <article
        v-for="(hit, index) in hits"
        :key="hit.pathId"
        class="result"
        :class="{ selected: index === selected }"
        @click="selected = index"
        @dblclick="open(hit)"
      >
        <div :class="badgeClass(hit)">{{ hit.ext || "file" }}</div>
        <div style="min-width: 0">
          <p class="result-name" v-html="highlight(hit.name)" />
          <p class="result-path" :title="hit.displayPath">{{ hit.displayPath }}</p>
          <p v-if="hit.snippet" class="result-snippet" v-html="highlight(hit.snippet)" />
          <div class="result-meta">
            <span v-for="kind in hit.matchKinds" :key="kind" class="chip accent">
              {{ matchLabel(kind) }}
            </span>
            <span v-for="source in hit.sources" :key="source.id" class="chip">{{ source.label }}</span>
            <span v-if="locatorText(hit)" class="chip">{{ locatorText(hit) }}</span>
            <span class="chip">{{ formatTime(hit.mtimeNs) }}</span>
            <span class="chip">{{ formatSize(hit.size) }}</span>
            <span v-if="hit.isCloudPlaceholder" class="chip warn">在线占位</span>
            <span v-else-if="hit.indexState === 'pending_extract'" class="chip">正文待提取</span>
            <span v-else-if="hit.indexState === 'failed'" class="chip danger">解析失败</span>
            <span v-else-if="hit.indexState === 'metadata_only'" class="chip">仅文件名</span>
          </div>
        </div>
        <div class="result-actions">
          <button class="btn small primary" @click.stop="open(hit)">
            <AppIcon name="open" :size="13" /> 打开
          </button>
          <button class="btn small" @click.stop="reveal(hit)">
            <AppIcon name="locate" :size="13" /> 定位
          </button>
        </div>
      </article>
    </div>

    <div v-if="hits.length && cursor" style="text-align: center; margin-top: 16px">
      <button class="btn" :disabled="loading" @click="runSearch(false)">加载更多</button>
    </div>

    <div v-if="!searched && !query" class="card card-pad" style="margin-top: 20px">
      <h2 class="section-title">无需配置，打开就能搜</h2>
      <p class="section-hint">
        应用使用当前 Windows 用户权限，自动发现桌面、文档、下载、图片与常见客户端落地目录。
        首次扫描在后台进行，文件名会立即出现，正文与图片文字随后补齐。
      </p>
      <div class="grid-2">
        <div class="stat">
          <div class="stat-label">已发现来源</div>
          <div class="stat-value">
            {{ store.bootstrap?.status.enabledSourceCount ?? 0 }}
            <span class="muted" style="font-size: 12px">个</span>
          </div>
        </div>
        <div class="stat">
          <div class="stat-label">已索引文件</div>
          <div class="stat-value">
            {{ (store.bootstrap?.status.fileCount ?? 0).toLocaleString("zh-CN") }}
          </div>
        </div>
      </div>
      <div class="toolbar" style="margin-top: 16px">
        <span class="muted small">试试搜索</span>
        <button
          v-for="example in ['报价单', '合同', '发票', '会议纪要']"
          :key="example"
          class="chip clickable"
          @click="query = example"
        >
          {{ example }}
        </button>
      </div>
    </div>

    <div v-if="searched && hits.length === 0 && !loading" class="empty">
      <AppIcon name="search" :size="28" />
      <h3>没有找到匹配的文件</h3>
      <p class="small">
        可以尝试更短的关键词、检查来源是否已启用，或到
        <button class="link-button" @click="emit('navigate', 'sources')">来源</button>
        页面确认扫描范围。
      </p>
    </div>
  </div>
</template>
