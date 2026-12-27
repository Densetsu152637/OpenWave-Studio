<script lang="ts">
  import { onMount } from "svelte";
  import type { StartInfo } from "../ipc/types";
  import type { StartActions } from "./start";

  let {
    actions,
    canSaveTemplate,
    onClose,
  }: {
    actions: StartActions;
    /** The open project holds something a template could keep. */
    canSaveTemplate: boolean;
    onClose: () => void;
  } = $props();

  let info = $state<StartInfo>({ recent: [], templates: [] });
  let templateName = $state("");
  let message = $state<string | null>(null);
  let busy = $state(false);

  async function refresh() {
    try {
      info = await actions.info();
    } catch (error) {
      message = String(error);
    }
  }

  /** Runs an action and leaves the screen when it replaced the project. */
  async function choose(action: () => Promise<boolean>) {
    busy = true;
    message = null;
    try {
      if (await action()) onClose();
    } catch (error) {
      message = String(error);
      await refresh();
    } finally {
      busy = false;
    }
  }

  async function save() {
    busy = true;
    message = null;
    try {
      if (await actions.saveTemplate(templateName)) {
        message = `Saved the template ${templateName.trim()}`;
        templateName = "";
        await refresh();
      }
    } catch (error) {
      message = String(error);
    } finally {
      busy = false;
    }
  }

  onMount(() => void refresh());
</script>

<svelte:window onkeydown={(event) => event.key === "Escape" && !busy && onClose()} />

<div class="start" role="dialog" aria-modal="true" aria-label="Start screen">
  <header>
    <h1>OpenWave Studio</h1>
    <button type="button" onclick={onClose} disabled={busy}>Close</button>
  </header>
  {#if message}<p class="message" role="status">{message}</p>{/if}
  <div class="columns">
    <section aria-label="Recent projects">
      <h2>Recent</h2>
      {#each info.recent as project (project.path)}
        <button
          type="button"
          class="entry"
          disabled={busy}
          onclick={() => choose(() => actions.openRecent(project.path))}
        >
          <strong>{project.name}</strong>
          <small>{project.path}</small>
        </button>
      {:else}
        <p class="none">No recent projects.</p>
      {/each}
      <button type="button" disabled={busy} onclick={() => choose(actions.openOther)}>
        Open another…
      </button>
    </section>
    <section aria-label="Templates">
      <h2>New from a template</h2>
      {#each info.templates as template (template.id)}
        <button
          type="button"
          class="entry"
          disabled={busy}
          onclick={() => choose(() => actions.useTemplate(template.id))}
        >
          <strong>{template.name}</strong>
          <small>{template.description || "Saved template"}</small>
        </button>
      {/each}
      {#if canSaveTemplate}
        <form
          onsubmit={(event) => {
            event.preventDefault();
            void save();
          }}
        >
          <input aria-label="Template name" placeholder="Template name" bind:value={templateName} />
          <button type="submit" disabled={busy || !templateName.trim()}>Save as template</button>
        </form>
      {/if}
    </section>
  </div>
</div>

<style>
  .start {
    position: fixed;
    inset: 0;
    z-index: 25;
    overflow: auto;
    padding: 24px 40px;
    background: var(--bg);
  }
  header {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }
  h1 {
    margin: 0;
    font-size: 1.4rem;
  }
  h2 {
    font-size: 1rem;
  }
  .columns {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 32px;
  }
  section {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
  }
  .entry {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    text-align: left;
  }
  small,
  .none {
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  form {
    display: flex;
    gap: 6px;
    margin-top: 10px;
  }
  form input {
    flex: 1;
  }
</style>
