<script setup lang="ts">
import { computed, ref, watch } from "vue";

import AppIcon from "../components/AppIcon.vue";
import { api, errorMessage } from "../api";
import { notify, refreshBootstrap, store } from "../store";
import type { ModelStatus, Settings } from "../types";

const draft = ref<Settings | null>(null);
const saving = ref(false);
const testing = ref(false);
const status = ref<ModelStatus | null>(null);
const question = ref("");

watch(
  () => store.bootstrap,
  (bootstrap) => {
    if (bootstrap && !draft.value) draft.value = { ...bootstrap.settings };
  },
  { immediate: true },
);

const capabilities = computed(() => store.bootstrap?.capabilities);
const modelEnabled = computed(() => draft.value?.embeddingEnabled || draft.value?.chatEnabled);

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

async function testConnection() {
  if (draft.value && dirty.value) await save();
  testing.value = true;
  try {
    status.value = await api.modelStatus();
    if (status.value.reachable) notify("已连接本机模型服务", "success");
    else notify(status.value.detail, "error");
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    testing.value = false;
  }
}

function ask() {
  notify("问答功能会在模型与向量索引就绪后启用；当前关键词搜索完全可用。", "info");
}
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
      请确认数据范围与目标地址。密钥不会写入日志。
    </div>

    <div v-if="draft" class="card card-pad">
      <h2 class="section-title">本机模型服务</h2>
      <p class="section-hint">
        支持 Ollama 原生协议（<span class="mono">/api/embed</span>、<span class="mono">/api/chat</span>）。
        未安装 Ollama 不影响首次扫描与基础搜索。
      </p>

      <div class="field" style="max-width: 420px">
        <label>服务地址</label>
        <input v-model="draft.ollamaBaseUrl" class="input" type="url" placeholder="http://127.0.0.1:11434" />
      </div>

      <div class="divider" />

      <div class="col">
        <label class="row between">
          <span>
            <strong>启用语义检索（Embedding）</strong>
            <span class="small muted" style="display: block">
              为正文片段生成向量，与关键词结果融合排序；失败时自动回退到全文搜索。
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
              使用检索到的证据回答问题，引用可回指到具体文件与片段。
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
      </div>

      <div v-if="status" class="banner" :class="status.reachable ? 'ok' : 'warn'" style="margin-top: 14px">
        {{ status.detail }}
        <span v-if="status.models.length" class="mono">
          （{{ status.models.slice(0, 6).join(", ") }}{{ status.models.length > 6 ? "…" : "" }}）
        </span>
      </div>
    </div>

    <div class="card card-pad">
      <h2 class="section-title">问答</h2>
      <p class="section-hint">
        问答只使用当前可见来源中检索到的证据，并在回答中标注 E1/E2 之类编号；没有证据时会直接说明未找到。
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
        <button class="btn primary" :disabled="!draft?.chatEnabled" @click="ask">提问</button>
      </div>
      <p v-if="!draft?.chatEnabled" class="small muted" style="margin-top: 10px">
        问答尚未启用。基础搜索不依赖模型，可以继续使用。
      </p>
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
