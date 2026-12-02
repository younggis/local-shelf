<script setup lang="ts">
import { computed, onMounted, ref } from "vue";

import AppIcon from "../components/AppIcon.vue";
import { open } from "@tauri-apps/plugin-dialog";
import { api, errorMessage } from "../api";
import { notify } from "../store";
import type { ChatHit, ChatStatus } from "../types";

const status = ref<ChatStatus | null>(null);
const query = ref("");
const searching = ref(false);
const importing = ref(false);
const hits = ref<ChatHit[]>([]);
const total = ref(0);
const tookMs = ref(0);
const lastReport = ref<string>("");

const enabled = computed(() => status.value?.enabled ?? false);
const consented = computed(() => status.value?.consented ?? false);

async function refresh() {
  try {
    status.value = await api.chatStatus();
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function consent(enable: boolean) {
  try {
    await api.setChatImport(true, enable);
    await refresh();
    notify(enable ? "已启用聊天记录导入" : "已选择暂不导入聊天记录", "success");
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function chooseDir() {
  try {
    const selected = await open({
      directory: true,
      multiple: false,
      title: "选择聊天记录导出目录",
    });
    if (typeof selected !== "string") return;
    await api.setChatImport(consented.value, enabled.value, selected);
    await refresh();
    notify("导出目录已更新；点「立即导入」开始解析", "success");
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function runImport() {
  importing.value = true;
  try {
    const report = await api.importChat();
    lastReport.value = `导入 ${report.filesImported} 个文件、${report.messages} 条消息；跳过 ${report.filesSkipped}，失败 ${report.failed}`;
    notify(lastReport.value, report.failed > 0 ? "info" : "success");
    await refresh();
    await runSearch();
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    importing.value = false;
  }
}

async function runSearch() {
  if (!query.value.trim()) {
    hits.value = [];
    total.value = 0;
    return;
  }
  searching.value = true;
  try {
    const page = await api.searchChat({ q: query.value.trim() });
    hits.value = page.hits;
    total.value = page.totalHits;
    tookMs.value = page.tookMs;
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    searching.value = false;
  }
}

async function removeSource(id: number) {
  if (!window.confirm("移除这个聊天导入来源？只删除索引里的消息，不会动导出文件。")) return;
  try {
    await api.removeChatSource(id);
    await refresh();
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

function formatTime(sentAt: number | null): string {
  if (!sentAt) return "";
  return new Date(sentAt * 1000).toLocaleString("zh-CN");
}

onMounted(refresh);
</script>

<template>
  <div>
    <div class="page-header">
      <div>
        <h1 class="page-title">聊天记录</h1>
        <p class="page-subtitle">
          导入你自己导出的聊天记录并做消息级搜索。程序只读取你选择的导出目录，不会连接或修改聊天客户端。
        </p>
      </div>
      <div class="row">
        <button class="btn" :disabled="importing" @click="chooseDir">选择导出目录</button>
        <button class="btn primary" :disabled="!enabled || importing" @click="runImport">
          <AppIcon name="refresh" :size="14" />
          {{ importing ? "正在导入…" : "立即导入" }}
        </button>
      </div>
    </div>

    <div v-if="!consented" class="card card-pad" style="border-color: var(--warn)">
      <h2 class="section-title">需要你的同意</h2>
      <p class="section-hint">
        聊天记录包含你和对方的信息。启用后，程序会读取下方导出目录里的文件、解析成消息并建立本地索引；
        不会上传，也不会写回聊天软件。你可以随时在这里关闭或删除索引。
      </p>
      <div class="row">
        <button class="btn primary" @click="consent(true)">同意并启用</button>
        <button class="btn" @click="consent(false)">暂不导入</button>
      </div>
    </div>

    <div v-if="status" class="card card-pad" style="margin-top: 16px">
      <div class="row between">
        <div>
          <div class="mono small">{{ status.exportDir }}</div>
          <div class="small muted">
            {{ status.messageCount.toLocaleString("zh-CN") }} 条消息 · {{ status.sources.length }} 个来源 ·
            {{ enabled ? "已启用" : "未启用" }}
          </div>
        </div>
        <div class="row">
          <span v-if="lastReport" class="small muted">{{ lastReport }}</span>
        </div>
      </div>
    </div>

    <div class="card card-pad" style="margin-top: 16px">
      <div class="row" style="gap: 8px">
        <input
          v-model="query"
          class="input"
          style="flex: 1"
          placeholder="搜索聊天内容，例如：报价单、地址、会议"
          @keyup.enter="runSearch"
        />
        <button class="btn" :disabled="searching" @click="runSearch">
          {{ searching ? "搜索中…" : "搜索" }}
        </button>
      </div>
      <p v-if="query && !searching" class="small muted" style="margin-top: 8px">
        找到 {{ total }} 条 · 用时 {{ tookMs }} ms
      </p>

      <div v-if="hits.length" class="col" style="gap: 10px; margin-top: 12px">
        <div v-for="hit in hits" :key="hit.messageId" class="card card-pad" style="padding: 12px">
          <div class="row between">
            <div class="small">
              <span class="chip">{{ hit.platform }}</span>
              <strong style="margin-left: 6px">{{ hit.conversationName ?? hit.conversationId }}</strong>
              <span v-if="hit.senderName" class="muted"> · {{ hit.senderName }}</span>
            </div>
            <div class="small muted">{{ formatTime(hit.sentAt) }}</div>
          </div>
          <p style="margin: 8px 0 0">{{ hit.snippet }}</p>
          <div class="row" style="margin-top: 8px">
            <button class="btn small" @click="api.revealChatSource(hit.sourceId)">定位导出文件</button>
          </div>
        </div>
      </div>
      <p v-else-if="query && !searching" class="muted" style="margin-top: 12px">没有匹配的消息。</p>
    </div>

    <div v-if="status && status.sources.length" class="card" style="margin-top: 16px">
      <table class="table">
        <thead>
          <tr>
            <th>平台</th>
            <th>账号/目录</th>
            <th>导出文件</th>
            <th style="width: 10%">消息数</th>
            <th style="width: 12%">导入时间</th>
            <th style="width: 8%"></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="source in status.sources" :key="source.id">
            <td><span class="chip">{{ source.platform }}</span></td>
            <td>{{ source.account || "—" }}</td>
            <td class="mono small" :title="source.exportPath">{{ source.exportPath }}</td>
            <td class="mono">{{ source.messageCount.toLocaleString("zh-CN") }}</td>
            <td class="small muted">{{ source.importedAt ?? "" }}</td>
            <td><button class="btn small danger" @click="removeSource(source.id)">移除</button></td>
          </tr>
        </tbody>
      </table>
    </div>

    <div v-if="status && !status.sources.length" class="card card-pad" style="margin-top: 16px">
      <p class="muted">
        还没有导入任何聊天记录。支持：QQ「消息管理器」导出的 .txt、企业微信导出的文本、以及第三方工具产出的解密
        .db 副本或 .jsonl。把文件放进上面的目录后点「立即导入」。
      </p>
    </div>
  </div>
</template>
