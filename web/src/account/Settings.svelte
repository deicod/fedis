<script lang="ts">
  import Field from "../parts/Field.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { type Language, preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { settings } from "../words/settings.ts";

  const words = $derived(settings());

  function speak(language: Language) {
    const before = preferences.language;
    preferences.choose("language", language);
    notices.show(settings().changed, () =>
      preferences.choose("language", before),
    );
  }
</script>

<Title text={words.title} />
<div>
  <p>{words.scope}</p>
  <Field label={words.language}>
    {#snippet control(attributes)}
      <select {...attributes} bind:value={() => preferences.language, speak}>
        <option value="en" lang="en">English</option>
        <option value="de" lang="de">Deutsch</option>
      </select>
    {/snippet}
  </Field>
  <Field label={words.scheme}>
    {#snippet control(attributes)}
      <select
        {...attributes}
        bind:value={
          () => preferences.scheme,
          (scheme) => preferences.choose("scheme", scheme)
        }
      >
        <option value="system">{words.system}</option>
        <option value="light">{words.light}</option>
        <option value="dark">{words.dark}</option>
      </select>
    {/snippet}
  </Field>
  <Field label={words.keys} hint={words.keysHint}>
    {#snippet control(attributes)}
      <input
        {...attributes}
        type="checkbox"
        bind:checked={
          () => preferences.keys,
          (on) => preferences.choose("keys", on ? "on" : "off")
        }
      />
    {/snippet}
  </Field>
</div>

<style>
  div {
    display: grid;
    gap: var(--space-6);
    max-inline-size: 26rem;
    padding-block: var(--space-4);
  }

  p {
    color: var(--quiet);
  }
</style>
