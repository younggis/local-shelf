<script setup lang="ts">
import { computed, ref } from "vue";
import { open } from "@tauri-apps/plugin-dialog";

import AppIcon from "../components/AppIcon.vue";
import { api, errorMessage } from "../api";
import { notify, refreshBootstrap, store } from "../store";
import type { RuleReport, Source } from "../types";

const adding = ref(false);
const refreshing = ref(false);

const sources = computed<Source[]>(() => store.bootstrap?.sources ?? []);
const reports = computed<RuleReport[]>(() => store.bootstrap?.rules ?? []);

const ruleStatusText: Record<RuleReport["status"], string> = {
  matched: "已命中",
  app_absent: "未安装",
  path_missing: "路径不存在",
  signature_mismatch: "结构不符",
  unreadable: "当前用户不可读",
};

const ruleStatusClass: Record<RuleReport["status"], string> = {
  matched: "ok",
  app_absent: "",
  path_missing: "",
  signature_mismatch: "warn",
  unreadable: "warn",
};

const stateText: Record<string, string> = {
  pending: "待扫描",
  scanning: "扫描中",
  online: "在线",
  partial: "部分受限",
  offline: "离线",
  disabled: "已停用",
};

const kindText: Record<string, string> = {
  known_folder: "系统目录",
  app_rule: "应用目录",
  migration_candidate: "迁移盘",
  manual: "手动添加",
  volume: "整盘",
};

async function toggle(source: Source) {
  try {
    await api.setSourceEnabled(source.id, !source.enabled);
    await refreshBootstrap();
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function addFolder() {
  adding.value = true;
  try {
    const selected = await open({
      directory: true,
      multiple: false,
      title: "选择要加入索引的文件夹",
    });
    if (typeof selected === "string") {
      await api.addSource(selected);
      await refreshBootstrap();
      notify("已添加目录并开始扫描", "success");
    }
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    adding.value = false;
  }
}

async function addVolume() {
  adding.value = true;
  try {
    const selected = await open({
      directory: true,
      multiple: false,
      title: "选择要整盘索引的盘符或目录（只索引文档与图片）",
    });
    if (typeof selected === "string") {
      await api.addSource(selected, undefined, true, false);
      await refreshBootstrap();
      notify("已添加整盘来源：只索引文档与图片，图片默认不 OCR", "success");
    }
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    adding.value = false;
  }
}

async function toggleOcr(source: Source) {
  try {
    await api.setSourceOcr(source.id, !source.ocrImages);
    await refreshBootstrap();
    notify(
      source.ocrImages
        ? "已关闭该来源的图片 OCR；下次扫描生效"
        : "已开启该来源的图片 OCR；下次扫描生效（图片较多时会持续较久）",
      "success",
    );
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

async function refreshRules() {
  refreshing.value = true;
  try {
    await api.refreshRules();
    await refreshBootstrap();
    notify("已重新探测来源", "success");
  } catch (error) {
    notify(errorMessage(error), "error");
  } finally {
    refreshing.value = false;
  }
}

async function remove(source: Source) {
  if (!window.confirm(`移除「${source.label}」？源文件不会被删除，只是不再参与索引。`)) return;
  try {
    await api.removeSource(source.id);
    await refreshBootstrap();
  } catch (error) {
    notify(errorMessage(error), "error");
  }
}

function shortPath(path: string, limit = 64): string {
  const chars = [...path];
  if (chars.length <= limit) return path;
  return `…${chars.slice(chars.length - limit + 1).join("")}`;
}
</script>

<template>
  <div>
    <div class="page-header">
      <div>
        <h1 class="page-title">来源</h1>
        <p class="page-subtitle">
          自动发现的目录与手动添加的目录都在这里统一控制；关闭某个来源后，它的文件不会再出现在搜索和问答中。
        </p>
      </div>
      <div class="row">
        <button class="btn" :disabled="refreshing" @click="refreshRules">
          <AppIcon name="refresh" :size="14" />
          {{ refreshing ? "正在探测" : "重新发现" }}
        </button>
        <button class="btn primary" :disabled="adding" @click="addFolder">
          <AppIcon name="plus" :size="14" />
          添加目录
        </button>
        <button class="btn" :disabled="adding" @click="addVolume">
          <AppIcon name="plus" :size="14" />
          添加整盘
        </button>
      </div>
    </div>

    <div class="card">
      <table class="table">
        <thead>
          <tr>
            <th style="width: 24%">来源</th>
            <th>路径</th>
            <th style="width: 9%">类型</th>
            <th style="width: 9%">置信度</th>
            <th style="width: 9%">状态</th>
            <th style="width: 8%">文件</th>
            <th style="width: 6%">启用</th>
            <th style="width: 6%"></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="source in sources" :key="source.id">
            <td>
              <div style="font-weight: 600">{{ source.label }}</div>
              <div class="small muted">{{ source.ruleId }}</div>
            </td>
            <td>
              <div class="mono" :title="source.displayPath">{{ shortPath(source.displayPath) }}</div>
              <div v-if="source.evidence.length" class="small muted">
                {{ source.evidence.slice(0, 2).join(" · ") }}
              </div>
            </td>
            <td>
              <span class="chip">{{ kindText[source.kind] ?? source.kind }}</span>
              <div v-if="source.wholeDrive" class="small muted" style="margin-top: 6px">
                图片 OCR
                <button
                  class="switch"
                  :class="{ on: source.ocrImages }"
                  :aria-label="source.ocrImages ? '关闭图片 OCR' : '开启图片 OCR'"
                  @click="toggleOcr(source)"
                />
              </div>
            </td>
            <td>
              <span
                class="chip"
                :class="source.confidence === 'verified' ? 'ok' : 'warn'"
                :title="
                  source.confidence === 'verified'
                    ? '已在实机验证'
                    : '按规划书路径矩阵推断，尚未在真实客户端版本验证'
                "
              >
                {{ source.confidence === "verified" ? "已验证" : "候选" }}
              </span>
            </td>
            <td>
              <span class="chip" :class="source.state === 'online' ? 'ok' : source.state === 'partial' ? 'warn' : ''">
                {{ stateText[source.state] ?? source.state }}
              </span>
            </td>
            <td class="mono">{{ source.fileCount.toLocaleString("zh-CN") }}</td>
            <td>
              <button
                class="switch"
                :class="{ on: source.enabled }"
                :aria-label="source.enabled ? '停用来源' : '启用来源'"
                @click="toggle(source)"
              />
            </td>
            <td>
              <button
                v-if="
                  (source.kind === 'manual' || source.kind === 'volume') &&
                  source.ruleId !== 'windows.volume'
                "
                class="btn small danger"
                @click="remove(source)"
              >
                移除
              </button>
            </td>
          </tr>
          <tr v-if="sources.length === 0">
            <td colspan="8" class="muted" style="text-align: center; padding: 28px">
              还没有登记任何来源。点击「重新发现」或「添加目录」开始。
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <div class="card card-pad">
      <h2 class="section-title">规则探测结果</h2>
      <p class="section-hint">
        「已验证」表示目录规则已在本机通过系统 API 或真实结构确认；「候选」表示路径来自规划书的路径矩阵，
        还需要在真实客户端版本上复核。未命中的规则不会影响其他来源。
      </p>
      <table class="table">
        <thead>
          <tr>
            <th style="width: 22%">规则</th>
            <th style="width: 12%">结果</th>
            <th>说明</th>
            <th style="width: 30%">候选路径</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="report in reports" :key="report.ruleId">
            <td>
              <div style="font-weight: 600">{{ report.label }}</div>
              <div class="small muted mono">{{ report.ruleId }}</div>
            </td>
            <td>
              <span class="chip" :class="ruleStatusClass[report.status]">
                {{ ruleStatusText[report.status] }}
              </span>
            </td>
            <td class="small">{{ report.detail }}</td>
            <td class="small mono">
              <div v-for="candidate in report.candidates.slice(0, 3)" :key="candidate" :title="candidate">
                {{ shortPath(candidate, 52) }}
              </div>
              <span v-if="report.candidates.length === 0" class="muted">—</span>
            </td>
          </tr>
          <tr v-if="reports.length === 0">
            <td colspan="4" class="muted" style="text-align: center; padding: 22px">
              尚未运行规则探测。
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</template>
