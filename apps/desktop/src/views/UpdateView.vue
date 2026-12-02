<script setup lang="ts">
import { open } from "@tauri-apps/plugin-dialog";
import { computed, ref, watch } from "vue";

import AppIcon from "../components/AppIcon.vue";
import { api, errorMessage } from "../api";
import { notify, refreshBootstrap, store } from "../store";
import type { DataDirInfo, ScheduleMode, Settings } from "../types";

const draft = ref<Settings | null>(null);
const saving = ref(false);
const busy = ref(false);
const moving = ref(false);
const dataDir = ref<DataDirInfo | null>(null);

const runtime = computed(() => store.runtime);
const scanning = computed(() => runtime.value?.running ?? false);
const progress = computed(() => runtime.value?.progress ?? null);
const status = computed(() => store.bootstrap?.status);
const lastScan = computed(() => store.bootstrap?.lastScan);

watch(
  () => store.bootstrap,
  (bootstrap) => {
    if (bootstrap && !draft.value) draft.value = { ...bootstrap.settings };
  },
  { immediate: true },
);

const dirty = computed(() => {
  if (!draft.value || !store.bootstrap) return false;
  return JSON.stringify(draft.value) !== JSON.stringify(store.bootstrap.settings);
});

function formatBytes(bytes: number): string {
  if (!bytes) return "0 MB";
  const mb = bytes / (1024 * 1024);
  return mb >= 1024 ? `${(mb / 1024).toFixed(2)} GB` : `${mb.toFixed(1)} MB`;
}

async function loadDataDir() {
  try {
    dataDir.value = await api.dataDir();
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function moveIndex() {
  try {
    const target = await open({ directory: true, multiple: false, title: "选择索引库新位置（空目录）" });
    if (typeof target !== "string") return;
    if (!window.confirm(`将索引库迁移到 ${target}？迁移完成后需要重启应用。`)) return;
    moving.value = true;
    const moved = await api.moveIndexDir(target);
    await loadDataDir();
    notify(`已迁移到 ${moved}，请重启应用后生效`, "success");
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    moving.value = false;
  }
}

void loadDataDir();

const idleMinutes = computed({
  get: () => Math.round((draft.value?.idleSeconds ?? 600) / 60),
  set: (value: number) => {
    if (!draft.value) return;
    const minutes = Number.isFinite(value) ? Math.max(1, Math.round(value)) : 10;
    draft.value.idleSeconds = minutes * 60;
  },
});

function setMode(mode: ScheduleMode) {
  if (draft.value) draft.value.scheduleMode = mode;
}

async function save() {
  if (!draft.value) return;
  saving.value = true;
  try {
    await api.setSettings(draft.value);
    await refreshBootstrap();
    notify("设置已保存", "success");
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    saving.value = false;
  }
}

async function scanNow() {
  busy.value = true;
  try {
    const started = await api.requestScan();
    if (!started) notify("已有任务在进行，本次请求已合并", "info");
    else notify("已开始更新索引", "success");
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    busy.value = false;
  }
}

async function cancel() {
  try {
    await api.cancelScan();
    notify("已请求停止，当前批次会尽快退出", "info");
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function rebuild() {
  if (
    !window.confirm(
      "重建索引会清空本机索引（源文件不受影响），然后重新扫描。索引较大时可能需要几分钟，继续吗？",
    )
  )
    return;
  try {
    await api.rebuildIndex();
    notify("已开始重建索引", "success");
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function clear() {
  if (!window.confirm("清空索引会删除本机数据库中的文件、正文与向量记录，源文件不受影响。继续吗？")) return;
  try {
    await api.clearIndex();
    await refreshBootstrap();
    notify("索引已清空", "success");
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

function bytes(value: number | undefined): string {
  if (!value) return "0 B";
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(1)} KB`;
  if (value < 1024 * 1024 * 1024) return `${(value / 1024 / 1024).toFixed(1)} MB`;
  return `${(value / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

function when(value: string | null | undefined): string {
  if (!value) return "从未";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString("zh-CN", { hour12: false });
}
</script>

<template>
  <div>
    <div class="page-header">
      <div>
        <h1 class="page-title">更新与索引</h1>
        <p class="page-subtitle">
          默认每天 23:00 自动更新；关闭窗口后程序留在托盘，错过的时间段会在下次运行时补做一次。
        </p>
      </div>
      <div class="row">
        <button class="btn" :disabled="!scanning" @click="cancel">
          <AppIcon name="stop" :size="14" /> 停止
        </button>
        <button class="btn primary" :disabled="scanning || busy" @click="scanNow">
          <AppIcon name="refresh" :size="14" /> 立即更新
        </button>
      </div>
    </div>

    <div v-if="scanning" class="card card-pad">
      <div class="row between">
        <div>
          <div style="font-weight: 600">正在处理：{{ progress?.currentSource || "准备中" }}</div>
          <div class="small muted">
            已处理 {{ (progress?.processed ?? 0).toLocaleString("zh-CN") }} 个文件 ·
            新增 {{ (progress?.discovered ?? 0).toLocaleString("zh-CN") }} ·
            错误 {{ progress?.errorCount ?? 0 }}
          </div>
        </div>
        <span class="chip accent">{{ progress?.phase === "enumerated" ? "枚举完成，正在解析" : "枚举文件" }}</span>
      </div>
      <div class="progress" style="margin-top: 12px">
        <span :style="{ width: scanning ? '60%' : '100%' }" />
      </div>
    </div>

    <div class="stat-grid" style="margin-top: 16px">
      <div class="stat">
        <div class="stat-label">已索引文件</div>
        <div class="stat-value">{{ (status?.fileCount ?? 0).toLocaleString("zh-CN") }}</div>
      </div>
      <div class="stat">
        <div class="stat-label">正文片段</div>
        <div class="stat-value">{{ (status?.chunkCount ?? 0).toLocaleString("zh-CN") }}</div>
      </div>
      <div class="stat">
        <div class="stat-label">待处理任务</div>
        <div class="stat-value">{{ (runtime?.jobs.queued ?? 0) + (runtime?.jobs.running ?? 0) }}</div>
      </div>
      <div class="stat">
        <div class="stat-label">索引占用</div>
        <div class="stat-value small-value">{{ bytes(status?.dbBytes) }}</div>
      </div>
      <div class="stat">
        <div class="stat-label">上次完成</div>
        <div class="stat-value small-value">{{ when(status?.lastScanFinishedAt) }}</div>
      </div>
    </div>

    <div v-if="lastScan?.errorSummary" class="banner warn" style="margin-top: 14px">
      上次扫描有 {{ lastScan.errorCount }} 个目录访问受限，这些目录不会被当作已删除：{{
        lastScan.errorSummary
      }}
    </div>

    <div v-if="draft" class="card card-pad" style="margin-top: 16px">
      <h2 class="section-title">更新方式</h2>
      <p class="section-hint">三种模式只影响后台更新时机，不影响手动「立即更新」。</p>
      <div class="col">
        <label class="row" style="cursor: pointer">
          <input
            type="radio"
            name="mode"
            :checked="draft.scheduleMode === 'daily'"
            @change="setMode('daily')"
          />
          <span><strong>每日定时</strong> — 每天在指定时间更新一次</span>
        </label>
        <label class="row" style="cursor: pointer">
          <input
            type="radio"
            name="mode"
            :checked="draft.scheduleMode === 'idle'"
            @change="setMode('idle')"
          />
          <span><strong>空闲时</strong> — 用户离开指定时长后在后台低优先级更新</span>
        </label>
        <label class="row" style="cursor: pointer">
          <input
            type="radio"
            name="mode"
            :checked="draft.scheduleMode === 'manual'"
            @change="setMode('manual')"
          />
          <span><strong>手动</strong> — 只在点击「立即更新」时运行</span>
        </label>
      </div>

      <div class="grid-2" style="margin-top: 16px">
        <div class="field">
          <label>每日更新时间</label>
          <input v-model="draft.dailyTime" class="input" type="time" :disabled="draft.scheduleMode !== 'daily'" />
        </div>
        <div class="field">
          <label>空闲阈值（分钟）</label>
          <input
            v-model.number="idleMinutes"
            class="input"
            type="number"
            min="1"
            max="240"
            :disabled="draft.scheduleMode !== 'idle'"
          />
        </div>
      </div>

      <div class="divider" />

      <div class="col">
        <label class="row between">
          <span>
            <strong>登录时启动后台更新</strong>
            <span class="small muted" style="display: block">
              在托盘常驻，不弹出窗口；可在任务管理器退出。
            </span>
          </span>
          <button
            class="switch"
            :class="{ on: draft.runOnStartup }"
            @click="draft.runOnStartup = !draft.runOnStartup"
          />
        </label>
        <label class="row between">
          <span>
            <strong>关闭窗口后留在托盘</strong>
            <span class="small muted" style="display: block">
              关闭后继续按计划更新；使用托盘「完全退出」才会结束进程。
            </span>
          </span>
          <button
            class="switch"
            :class="{ on: draft.keepInTray }"
            @click="draft.keepInTray = !draft.keepInTray"
          />
        </label>
        <label class="row between">
          <span>
            <strong>图片文字识别（OCR）</strong>
            <span class="small muted" style="display: block">
              使用本机模型，无需联网；关闭后图片只索引文件名。
            </span>
          </span>
          <button class="switch" :class="{ on: draft.ocrEnabled }" @click="draft.ocrEnabled = !draft.ocrEnabled" />
        </label>
      </div>

      <div class="row" style="margin-top: 18px">
        <button class="btn primary" :disabled="!dirty || saving" @click="save">
          {{ saving ? "保存中…" : "保存设置" }}
        </button>
        <span v-if="dirty" class="small muted">有未保存的更改</span>
      </div>
    </div>

    <div class="card card-pad" style="margin-top: 16px">
      <h2 class="section-title">整盘扫描</h2>
      <p class="section-hint">
        默认把每个固定磁盘都加成「整盘」来源：只索引文档与图片，跳过系统、程序与包缓存目录，图片默认只登记文件名。
        关闭后不再自动登记新磁盘；已有来源仍可在「来源」页单独停用。
      </p>
      <label v-if="draft" class="row between">
        <span>
          <strong>自动扫描所有固定磁盘</strong>
          <span class="small muted" style="display: block">
            首次开启会遍历全部磁盘，元数据阶段约 1–3 分钟，正文解析在后台继续。
          </span>
        </span>
        <button
          class="switch"
          :class="{ on: draft.autoScanDrives }"
          :aria-label="draft.autoScanDrives ? '关闭自动整盘扫描' : '开启自动整盘扫描'"
          @click="draft.autoScanDrives = !draft.autoScanDrives"
        />
      </label>
      <div class="row" style="margin-top: 10px">
        <button class="btn" :disabled="!dirty || saving" @click="save">
          {{ saving ? "保存中…" : "保存设置" }}
        </button>
      </div>
    </div>

    <div class="card card-pad" style="margin-top: 16px">
      <h2 class="section-title">索引库位置</h2>
      <p class="section-hint">
        整盘索引会让数据库增长到数 GB。可以先迁移到空间更大的磁盘；迁移会生成一致性快照，重启应用后生效，旧目录不会自动删除。
      </p>
      <div v-if="dataDir" class="col" style="gap: 6px">
        <div class="mono small">{{ dataDir.dbPath }}</div>
        <div class="small muted">
          当前占用 {{ formatBytes(dataDir.dbBytes) }} · 默认目录 {{ dataDir.defaultDir }}
        </div>
      </div>
      <div class="row" style="margin-top: 12px">
        <button class="btn" :disabled="moving" @click="moveIndex">
          {{ moving ? "正在迁移…" : "迁移索引库…" }}
        </button>
        <span class="small muted">目标目录需为空且可写；迁移完成后请手动重启应用。</span>
      </div>
    </div>

    <div class="card card-pad" style="margin-top: 16px">
      <h2 class="section-title">维护</h2>
      <p class="section-hint">
        索引保存在本机用户数据目录，包含文件名、正文片段与（启用后）向量。清除或重建只影响本应用的索引，不会修改源文件。
      </p>
      <div class="row">
        <button class="btn" :disabled="scanning" @click="rebuild">重建索引</button>
        <button class="btn danger" :disabled="scanning" @click="clear">清空索引</button>
      </div>
    </div>
  </div>
</template>
