<script lang="ts">
  import Field from "../parts/Field.svelte";
  import { APPEAL } from "../shell/entries.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { type Language, preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { access } from "../words/access.ts";
  import { alerts } from "../words/alerts.ts";
  import { requests } from "../words/requests.ts";
  import { settings } from "../words/settings.ts";

  const acting = getApi().session?.acting;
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
  {#if acting}
    <a href="/settings/access">{access().title}</a>
    <a href="/settings/alerts">{alerts().title}</a>
    <a href={APPEAL}>{words.decisions}</a>
    <a href="/settings/profile">{words.editor}</a>
    <p>{words.profile(acting.account.acct)}</p>
    <a href="/settings/notifications">{requests().policy}</a>
    <a href="/settings/team">{words.team}</a>
  {/if}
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

  a {
    display: grid;
    align-items: center;
    justify-self: start;
    min-block-size: 2.75rem;
  }
</style>
