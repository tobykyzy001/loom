<script setup lang="ts">
/**
 * Unified 52px single-row console page header for all console views.
 * Replaces the 26px marketing slogans and duplicated stat blocks: title +
 * one authoritative count + a one-sentence fact boundary + action slot.
 */
withDefaults(defineProps<{
  title: string
  count?: string
  note?: string
}>(), { count: '', note: '' })
</script>

<template>
  <header class="console-header">
    <div class="console-header-main">
      <h1 class="console-title">{{ title }}</h1>
      <span v-if="count" class="console-count">{{ count }}</span>
      <span v-if="note" class="console-note">{{ note }}</span>
    </div>
    <div v-if="$slots.actions" class="console-header-actions"><slot name="actions" /></div>
  </header>
</template>
