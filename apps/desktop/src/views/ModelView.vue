<script setup lang="ts">
import { computed, ref, watch } from "vue";

import AppIcon from "../components/AppIcon.vue";
import { api, errorMessage } from "../api";
import { notify, refreshBootstrap, store } from "../store";
import type { Answer, EmbedReport, ModelStatus, ModelTestResult, Settings } from "../types";

const draft = ref<Settings | null>(null);
const saving = ref(false);
const testing = ref(false);
const building = ref(false);
const asking = ref(false);
const status = ref<ModelStatus | null>(null);
const testResult = ref<ModelTestResult | null>(null);
const embedReport = ref<EmbedReport | null>(null);
const answer = ref<Answer | null>(null);
const question = ref("");
const askToken = ref(0);

watch(
  () => store.bootstrap,
  (bootstrap) => {
    if (bootstrap && !draft.value) draft.value = { ...bootstrap.settings };
  },
  { immediate: true },
);

const capabilities = computed(() => store.bootstrap?.capabilities);
const modelEnabled = computed(() => draft.value?.embeddingEnabled || draft.value?.chatEnabled);
const coverage = computed(() => status.value?.coverage ?? null);

const dirty = computed(() => {
  if (!draft.value || !store.bootstrap) return false;
  return JSON.stringify(draft.value) !== JSON.stringify(store.bootstrap.settings);
});

async function save() {
  if (!draft.value) return;
  saving.value = true;
  try {
    await api.setSettings(draft.value);
    await refreshBootstrap();
    notify("模型设置已保存", "success");
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    saving.value = false;
  }
}

async function refreshStatus() {
  try {
    status.value = await api.modelStatus();
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function testConnection() {
  if (draft.value && dirty.value) await save();
  testing.value = true;
  testResult.value = null;
  try {
    testResult.value = await api.testModel();
    if (testResult.value.reachable) notify("模型服务可达", "success");
    else notify(testResult.value.detail, "error");
    await refreshStatus();
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    testing.value = false;
  }
}

async function buildEmbeddings() {
  if (draft.value && dirty.value) await save();
  building.value = true;
  embedReport.value = null;
  try {
    embedReport.value = await api.buildEmbeddings();
    await refreshStatus();
    notify(
      `向量索引完成 ${embedReport.value.embedded} 个片段，剩余 ${embedReport.value.remaining}`,
      "success",
    );
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    building.value = false;
  }
}

async function ask() {
  const text = question.value.trim();
  if (!text) return;
  if (draft.value && dirty.value) await save();
  const token = ++askToken.value;
  asking.value = true;
  answer.value = null;
  try {
    const result = await api.ask(text);
    if (token !== askToken.value) return;
    answer.value = result;
  } catch (error) {
    if (token !== askToken.value) return;
    notify(errorMessage(error), "error");
  } finally {
    if (token === askToken.value) asking.value = false;
  }
}

async function cancelAsk() {
  askToken.value += 1;
  asking.value = false;
  try {
    await api.cancelAnswer();
    notify("已取消本次回答", "info");
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function openEvidence(pathId: number) {
  try {
    await api.openFile(pathId);
  } catch (error) {
    notify(errorMessage(error), "error");
  }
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

function renderAnswer(text: string): string {
  return escapeHtml(text).replace(
    /\[E(\d+)\]/g,
    '<span class="citation">[E$1]</span>',
  );
}

refreshStatus();
</script>

<template>
  <div>
    <div class="page-header">
      <div>
        <h1 class="page-title">模型与问答</h1>
        <p class="page-subtitle">
          默认关闭。不启用任何模型时，文件名、正文、图片文字与打开原件全部可用。
        </p>
      </div>
      <span class="chip" :class="modelEnabled ? 'accent' : ''">
        {{ modelEnabled ? "已启用" : "默认关闭" }}
      </span>
    </div>

    <div class="banner" style="margin-bottom: 16px">
      语义检索与问答会把选中的正文片段发送给模型服务。默认只使用本机 Ollama；启用远程服务前，
      请确认数据范围与目标地址。失败时自动回退到关键词搜索。
    </div>

    <div v-if="draft" class="card card-pad">
      <h2 class="section-title">模型服务</h2>
      <p class="section-hint">
        本机 Ollama（<span class="mono">/api/embed</span>、<span class="mono">/api/chat</span>）或任意
        OpenAI 兼容服务（DashScope 兼容模式、vLLM、OpenAI）。未安装服务不影响扫描与基础搜索。
      </p>

      <div class="field" style="max-width: 360px">
        <label>服务类型</label>
        <div class="row" style="gap: 8px">
          <button
            class="btn"
            :class="{ primary: draft.modelProvider === 'ollama' }"
            @click="draft.modelProvider = 'ollama'"
          >
            本机 Ollama
          </button>
          <button
            class="btn"
            :class="{ primary: draft.modelProvider === 'openai' }"
            @click="draft.modelProvider = 'openai'"
          >
            OpenAI 兼容
          </button>
        </div>
      </div>

      <div class="grid-2" style="margin-top: 14px">
        <div v-if="draft.modelProvider === 'ollama'" class="field">
          <label>服务地址</label>
          <input v-model="draft.ollamaBaseUrl" class="input" type="url" placeholder="http://127.0.0.1:11434" />
        </div>
        <template v-else>
          <div class="field">
            <label>Base URL（含版本段）</label>
            <input
              v-model="draft.openaiBaseUrl"
              class="input"
              type="url"
              placeholder="https://dashscope.aliyuncs.com/compatible-mode/v1"
            />
          </div>
          <div class="field">
            <label>API Key</label>
            <input
              v-model="draft.openaiApiKey"
              class="input"
              type="password"
              placeholder="留空则读取 MODEL_OPENAI_API_KEY"
            />
            <span class="small muted">保存在本机设置中，仅用于该地址；环境变量优先。</span>
          </div>
        </template>
        <div class="field">
          <label>Embedding 输出维度</label>
          <input v-model.number="draft.embeddingDims" class="input" type="number" min="1" max="8192" />
          <span class="small muted">必须与模型实际输出一致；不一致会拒绝写入向量。</span>
        </div>
      </div>

      <div class="divider" />

      <div class="col">
        <label class="row between">
          <span>
            <strong>启用语义检索（Embedding）</strong>
            <span class="small muted" style="display: block">
              为正文片段生成向量，与关键词结果用 RRF 融合；失败时回退全文搜索。
            </span>
          </span>
          <button
            class="switch"
            :class="{ on: draft.embeddingEnabled }"
            @click="draft.embeddingEnabled = !draft.embeddingEnabled"
          />
        </label>
        <div class="field" style="max-width: 420px">
          <label>Embedding 模型</label>
          <input v-model="draft.embeddingModel" class="input" :disabled="!draft.embeddingEnabled" />
        </div>

        <label class="row between" style="margin-top: 8px">
          <span>
            <strong>启用问答（Chat）</strong>
            <span class="small muted" style="display: block">
              只依据检索到的证据回答，引用可回指到具体文件与片段。
            </span>
          </span>
          <button
            class="switch"
            :class="{ on: draft.chatEnabled }"
            @click="draft.chatEnabled = !draft.chatEnabled"
          />
        </label>
        <div class="field" style="max-width: 420px">
          <label>Chat 模型</label>
          <input v-model="draft.chatModel" class="input" :disabled="!draft.chatEnabled" />
        </div>
      </div>

      <div class="row" style="margin-top: 18px">
        <button class="btn primary" :disabled="!dirty || saving" @click="save">
          {{ saving ? "保存中…" : "保存设置" }}
        </button>
        <button class="btn" :disabled="testing" @click="testConnection">
          <AppIcon name="refresh" :size="14" />
          {{ testing ? "正在检测" : "测试连接" }}
        </button>
        <button class="btn" :disabled="building || !draft.embeddingEnabled" @click="buildEmbeddings">
          {{ building ? "正在建立向量索引…" : "建立向量索引" }}
        </button>
      </div>

      <div v-if="testResult" class="banner" :class="testResult.reachable ? 'ok' : 'warn'" style="margin-top: 14px">
        <div>{{ testResult.detail }}</div>
        <div class="small">
          Embedding：{{ testResult.embeddingOk ? "可用" : "未验证" }}
          <span v-if="testResult.embeddingDims">
            （检测维度 {{ testResult.embeddingDims }} / 配置 {{ testResult.declaredDims }}）
          </span>
          · Chat：{{ testResult.chatOk ? "可用" : "未验证" }}
        </div>
      </div>

      <div v-if="embedReport" class="banner" style="margin-top: 12px">
        向量索引：已写入 {{ embedReport.embedded }} 个片段，剩余 {{ embedReport.remaining }}
        <span v-if="embedReport.cancelled">（已取消）</span>
        · {{ embedReport.tookMs }} ms
      </div>

      <div v-if="coverage" class="small muted" style="margin-top: 12px">
        语义覆盖：{{ coverage.vectors.toLocaleString("zh-CN") }} / {{ coverage.chunks.toLocaleString("zh-CN") }}
        个片段<span v-if="coverage.complete">（完整）</span>
        <span v-else>（部分：全文搜索仍覆盖全部来源）</span>
      </div>
    </div>

    <div class="card card-pad">
      <h2 class="section-title">问答</h2>
      <p class="section-hint">
        回答只能引用本次发送过的证据（E1、E2…），由应用映射回文件；没有证据时会直接说明未找到。
      </p>
      <div class="row">
        <input
          v-model="question"
          class="input"
          style="flex: 1"
          placeholder="例如：上季度的报价单里含税总价是多少？"
          :disabled="!draft?.chatEnabled"
          @keydown.enter="ask"
        />
        <button class="btn primary" :disabled="!draft?.chatEnabled || asking" @click="ask">
          {{ asking ? "检索并回答…" : "提问" }}
        </button>
        <button v-if="asking" class="btn" @click="cancelAsk">取消</button>
      </div>

      <p v-if="!draft?.chatEnabled" class="small muted" style="margin-top: 10px">
        问答尚未启用。基础搜索不依赖模型，可以继续使用。
      </p>

      <div v-if="answer" style="margin-top: 16px">
        <div class="banner" :class="answer.uncited || answer.degraded ? 'warn' : 'ok'">
          <div style="white-space: pre-wrap" v-html="renderAnswer(answer.text)" />
          <div class="small" style="margin-top: 6px">
            {{ answer.provider }} · {{ answer.tookMs }} ms ·
            {{ answer.evidence.length }} 条证据
          </div>
          <div v-if="answer.uncited" class="small">
            回答没有标注任何有效引用，请以证据原文为准。
          </div>
          <div v-if="answer.invalidCitations.length" class="small">
            忽略了不存在的引用：{{ answer.invalidCitations.join("、") }}
          </div>
        </div>

        <table class="table" style="margin-top: 12px">
          <thead>
            <tr>
              <th style="width: 6%">编号</th>
              <th style="width: 30%">文件</th>
              <th>片段</th>
              <th style="width: 12%"></th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="item in answer.evidence" :key="item.id">
              <td class="mono">{{ item.id }}</td>
              <td>
                <div style="font-weight: 600">{{ item.name }}</div>
                <div class="small muted mono">{{ item.displayPath }}</div>
              </td>
              <td class="small">{{ item.snippet }}</td>
              <td>
                <button class="btn small" @click="openEvidence(item.pathId)">打开</button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <div class="card card-pad">
      <h2 class="section-title">本机能力状态</h2>
      <table class="table">
        <tbody>
          <tr>
            <td style="width: 34%">PDF 文本解析</td>
            <td>
              <span class="chip" :class="capabilities?.pdfReady ? 'ok' : 'warn'">
                {{ capabilities?.pdfReady ? "就绪" : "不可用" }}
              </span>
              <span class="small muted mono"> {{ capabilities?.pdfDetail }}</span>
            </td>
          </tr>
          <tr>
            <td>离线中文 OCR</td>
            <td>
              <span class="chip" :class="capabilities?.ocrReady ? 'ok' : 'warn'">
                {{ capabilities?.ocrReady ? "就绪" : "不可用" }}
              </span>
              <span class="small muted"> {{ capabilities?.ocrDetail }}</span>
            </td>
          </tr>
          <tr>
            <td>解析进程</td>
            <td>
              <span class="chip">
                {{ capabilities?.extractionMode === "sidecar" ? "独立工作进程" : "进程内（开发模式）" }}
              </span>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</template>

<style scoped>
:deep(.citation) {
  display: inline-block;
  padding: 0 5px;
  border-radius: 4px;
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-family: var(--mono);
  font-size: 0.85em;
}
</style>
