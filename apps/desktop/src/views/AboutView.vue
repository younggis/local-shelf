<script setup lang="ts">
import { computed } from "vue";

import { store } from "../store";

const bootstrap = computed(() => store.bootstrap);
const capabilities = computed(() => bootstrap.value?.capabilities);
</script>

<template>
  <div>
    <div class="page-header">
      <div>
        <h1 class="page-title">关于</h1>
        <p class="page-subtitle">本地资料搜索 · Windows x64 · 使用当前用户权限运行，不上传文件。</p>
      </div>
      <span class="chip mono">v{{ bootstrap?.version ?? "0.1.0" }}</span>
    </div>

    <div class="card card-pad">
      <h2 class="section-title">运行信息</h2>
      <table class="table">
        <tbody>
          <tr>
            <td style="width: 26%">版本</td>
            <td class="mono">{{ bootstrap?.version }}</td>
          </tr>
          <tr>
            <td>平台</td>
            <td class="mono">{{ bootstrap?.os }}</td>
          </tr>
          <tr>
            <td>数据目录</td>
            <td class="mono">{{ bootstrap?.dataDir }}</td>
          </tr>
          <tr>
            <td>索引数据库</td>
            <td class="mono">{{ bootstrap?.dbPath }}</td>
          </tr>
          <tr>
            <td>解析进程</td>
            <td>
              <span class="chip">
                {{ capabilities?.extractionMode === "sidecar" ? "独立工作进程" : "进程内（开发模式）" }}
              </span>
            </td>
          </tr>
          <tr>
            <td>SQLite</td>
            <td>
              <span class="mono">{{ capabilities?.sqliteVersion }}</span>
              <span class="chip" :class="capabilities?.fts5 ? 'ok' : 'danger'" style="margin-left: 8px">
                FTS5 {{ capabilities?.fts5 ? "可用" : "缺失" }}
              </span>
              <span class="chip" :class="capabilities?.trigram ? 'ok' : 'danger'">
                trigram {{ capabilities?.trigram ? "可用" : "缺失" }}
              </span>
            </td>
          </tr>
          <tr>
            <td>PDF 引擎</td>
            <td>
              <span class="chip" :class="capabilities?.pdfReady ? 'ok' : 'warn'">
                {{ capabilities?.pdfReady ? "已从应用目录加载" : "未加载" }}
              </span>
            </td>
          </tr>
          <tr>
            <td>离线 OCR</td>
            <td>
              <span class="chip" :class="capabilities?.ocrReady ? 'ok' : 'warn'">
                {{ capabilities?.ocrReady ? "模型就绪" : "模型未安装" }}
              </span>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <div class="card card-pad">
      <h2 class="section-title">数据与隐私</h2>
      <p class="section-hint" style="margin-bottom: 10px">
        索引可能包含文档正文、图片 OCR 文本，以及在启用语义检索后的向量。这些数据只保存在本机用户数据目录。
      </p>
      <ul class="small" style="margin: 0; padding-left: 18px; line-height: 1.9">
        <li>应用只读取文件，不修改、不移动、不删除源文件。</li>
        <li>没有 API Key、没有模型服务时，文件名、正文与图片文字搜索完全可用。</li>
        <li>云盘在线占位文件只登记元数据，不触发下载。</li>
        <li>当前用户不可读的目录会显示为「部分受限」，其中的文件不会被当作已删除。</li>
        <li>关闭某个来源后，它的文件会立即从搜索与问答结果中移除。</li>
      </ul>
    </div>

    <div class="card card-pad">
      <h2 class="section-title">已检测到的系统目录</h2>
      <table class="table">
        <thead>
          <tr>
            <th style="width: 24%">已知文件夹</th>
            <th>实际路径</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="folder in bootstrap?.knownFolders ?? []" :key="folder.id">
            <td>{{ folder.label }}</td>
            <td class="mono">{{ folder.path }}</td>
          </tr>
          <tr v-if="(bootstrap?.knownFolders ?? []).length === 0">
            <td colspan="2" class="muted">未解析到已知文件夹。</td>
          </tr>
        </tbody>
      </table>
    </div>

    <div class="card card-pad">
      <h2 class="section-title">第三方组件与许可</h2>
      <ul class="small" style="margin: 0; padding-left: 18px; line-height: 1.9">
        <li>PDFium（BSD-3-Clause）— PDF 文本解析</li>
        <li>SQLite（Public Domain）— 本地索引与全文检索（FTS5）</li>
        <li>Tauri、Vue、Rust 生态组件 — 桌面壳与界面</li>
        <li>OCR 模型（如启用）— 许可与版本记录在模型包清单中</li>
      </ul>
      <p class="small muted" style="margin-top: 10px">
        本版本未签名。安装包哈希与已验证的目录规则列表见发布说明。
      </p>
    </div>
  </div>
</template>
