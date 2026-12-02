<script setup lang="ts">
import { computed, onMounted, ref } from "vue";

import AppIcon from "./components/AppIcon.vue";
import AboutView from "./views/AboutView.vue";
import ChatView from "./views/ChatView.vue";
import ModelView from "./views/ModelView.vue";
import SearchView from "./views/SearchView.vue";
import SourcesView from "./views/SourcesView.vue";
import UpdateView from "./views/UpdateView.vue";
import { api, errorMessage } from "./api";
import { notify, initStore, refreshBootstrap, store } from "./store";

type ViewKey = "search" | "chat" | "sources" | "update" | "model" | "about";

const view = ref<ViewKey>("search");
const consentOpen = ref(false);
const consenting = ref(false);

const nav = computed(() => [
  { key: "search" as ViewKey, label: "搜索", icon: "search", count: "" },
  { key: "chat" as ViewKey, label: "聊天记录", icon: "message", count: "" },
  {
    key: "sources" as ViewKey,
    label: "来源",
    icon: "folder",
    count: store.bootstrap ? String(store.bootstrap.status.enabledSourceCount) : "",
  },
  { key: "update" as ViewKey, label: "更新与索引", icon: "refresh", count: "" },
  { key: "model" as ViewKey, label: "模型与问答", icon: "sparkles", count: "" },
  { key: "about" as ViewKey, label: "关于", icon: "info", count: "" },
]);

const running = computed(() => store.runtime?.running ?? false);
const progress = computed(() => store.progress);
const percent = computed(() => {
  const total = progress.value?.processed ?? 0;
  if (!total) return 0;
  const known = store.bootstrap?.status.fileCount ?? 0;
  if (known <= 0) return 12;
  return Math.min(96, Math.round((known / Math.max(known, total)) * 100));
});

const statusText = computed(() => {
  if (store.loading) return "正在启动…";
  if (running.value) {
    const current = progress.value?.currentSource;
    return current ? `正在索引：${current}` : "正在索引…";
  }
  if (store.bootstrap?.status.lastScanState === "completed") return "索引已就绪";
  return "等待首次扫描";
});

onMounted(async () => {
  await initStore();
  const settings = store.bootstrap?.settings;
  if (settings && !settings.chatImportConsented) {
    consentOpen.value = true;
  }
});

async function decideChatImport(enable: boolean) {
  consenting.value = true;
  try {
    await api.setChatImport(true, enable);
    await refreshBootstrap();
    consentOpen.value = false;
    if (enable) {
      view.value = "chat";
      notify("已启用聊天记录导入：把导出文件放进导出目录后点「立即导入」", "success");
    } else {
      notify("已跳过聊天记录导入，可随时在「聊天记录」页开启", "info");
    }
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    consenting.value = false;
  }
}
</script>

<template>
  <div class="app-shell">
    <aside class="sidebar">
      <div class="brand">
        <img class="brand-mark" src="/icon-64.png" alt="" />
        <div class="brand-text">
          <span class="brand-title">本地资料搜索</span>
          <span class="brand-sub">在这台电脑上找到你的文件</span>
        </div>
      </div>

      <nav class="nav">
        <button
          v-for="item in nav"
          :key="item.key"
          class="nav-item"
          :class="{ active: view === item.key }"
          @click="view = item.key"
        >
          <AppIcon :name="item.icon" />
          <span>{{ item.label }}</span>
          <span v-if="item.count" class="count">{{ item.count }}</span>
        </button>
      </nav>

      <div class="sidebar-footer">
        <span>
          <span
            class="status-dot"
            :class="running ? 'busy' : store.bootstrap?.status.lastScanState === 'completed' ? 'ok' : 'warn'"
          />
          {{ statusText }}
        </span>
        <span v-if="running" class="progress" style="margin-top: 6px">
          <span :style="{ width: percent + '%' }" />
        </span>
        <span v-if="store.bootstrap" class="mono">v{{ store.bootstrap.version }}</span>
      </div>
    </aside>

    <main class="content">
      <div v-if="store.error" class="banner error" style="margin-bottom: 16px">
        应用初始化失败：{{ store.error }}
      </div>

      <SearchView v-if="view === 'search'" @navigate="view = $event as ViewKey" />
      <ChatView v-else-if="view === 'chat'" />
      <SourcesView v-else-if="view === 'sources'" />
      <UpdateView v-else-if="view === 'update'" />
      <ModelView v-else-if="view === 'model'" />
      <AboutView v-else />

      <div v-if="consentOpen" class="consent-overlay">
        <div class="card card-pad consent-card">
          <h2 class="section-title">是否导入聊天记录？</h2>
          <p class="section-hint">
            聊天记录包含你和对方的信息。选择「导入」后，程序只读取你指定的导出目录（默认在本应用数据目录下的
            <span class="mono">chat-export</span>），解析成消息并建立本地索引；不上传、不修改聊天软件。
            你可以随时在「聊天记录」页关闭或删除索引。
          </p>
          <p class="section-hint">
            为避免误读，程序不会自行解密微信/QQ 的加密数据库；你可以放入官方导出（QQ 消息管理器 .txt、企业微信
            导出文件）、第三方工具产出的解密 .db 副本，或 .jsonl。
          </p>
          <div class="row" style="margin-top: 12px">
            <button class="btn primary" :disabled="consenting" @click="decideChatImport(true)">
              导入聊天记录
            </button>
            <button class="btn" :disabled="consenting" @click="decideChatImport(false)">
              暂不导入
            </button>
          </div>
        </div>
      </div>

      <Transition name="toast">
        <div v-if="store.toast" class="toast" :class="store.toastKind">{{ store.toast }}</div>
      </Transition>
    </main>
  </div>
</template>

<style scoped>
.toast-enter-active,
.toast-leave-active {
  transition: opacity 0.2s ease, transform 0.2s ease;
}
.toast-enter-from,
.toast-leave-to {
  opacity: 0;
  transform: translateY(6px);
}

.consent-overlay {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.45);
  display: flex;
  align-items: center;
  justify-content: center;
  z-index: 50;
}

.consent-card {
  max-width: 560px;
  margin: 16px;
}
</style>
