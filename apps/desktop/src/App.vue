<script setup lang="ts">
import { computed, onMounted, ref } from "vue";

import AppIcon from "./components/AppIcon.vue";
import AboutView from "./views/AboutView.vue";
import ModelView from "./views/ModelView.vue";
import SearchView from "./views/SearchView.vue";
import SourcesView from "./views/SourcesView.vue";
import UpdateView from "./views/UpdateView.vue";
import { initStore, store } from "./store";

type ViewKey = "search" | "sources" | "update" | "model" | "about";

const view = ref<ViewKey>("search");

const nav = computed(() => [
  { key: "search" as ViewKey, label: "搜索", icon: "search", count: "" },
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
});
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
      <SourcesView v-else-if="view === 'sources'" />
      <UpdateView v-else-if="view === 'update'" />
      <ModelView v-else-if="view === 'model'" />
      <AboutView v-else />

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
</style>
