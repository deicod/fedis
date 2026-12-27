<script lang="ts">
  import type { Long } from "../api/reading.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { about as words } from "../words/about.ts";
  import { day } from "../words/time.ts";
  import { naming } from "../write/languages.ts";
  import Content from "./Content.svelte";
  import { plain } from "./content.ts";
  import { personAddress } from "./links.ts";

  /** What an instance says about itself, for visitors and in the preview of staff */
  interface Props {
    /** The front door has it below the title. */
    description?: string;
    email: string;
    /** The handle of the profile that answers */
    contact: string;
    rules: string[];
    /** The front door says less and leaves out what is missing. */
    more?: { languages: string[]; text: Long; policy: Long };
    /** Whether the address of the page can lead to the policy */
    anchor?: boolean;
  }
  let {
    description,
    email,
    contact,
    rules,
    more,
    anchor = false,
  }: Props = $props();

  const html = (content: string) => ({ ...plain(""), content });
  const languages = $derived.by(() => {
    const { language } = preferences;
    const name = naming(language);
    return new Intl.ListFormat(language).format(
      (more?.languages ?? []).map((tag) => name(tag) ?? tag),
    );
  });
  /** Everything else in an address could add to the message. */
  const mail = $derived(
    `mailto:${email.replace(/^[^@]+/, (name) => encodeURIComponent(name))}`,
  );
</script>

{#if description}<Content post={plain(description)} />{/if}
{#if rules.length || more}
  <section>
    <h2>{words().rules}</h2>
    {#if rules.length}
      <ol>
        {#each rules as rule, n (n)}
          <li><Content post={plain(rule)} /></li>
        {/each}
      </ol>
    {:else}
      <p>{words().noRules}</p>
    {/if}
  </section>
{/if}
{#if email || contact || more}
  <section>
    <h2>{words().contact}</h2>
    {#if contact}
      <a href={personAddress(contact)}><bdi>@{contact}</bdi></a>
    {/if}
    {#if email}<a href={mail}><bdi>{email}</bdi></a>{/if}
    {#if !email && !contact}<p>{words().noContact}</p>{/if}
    {#if languages}<p>{words().languages(languages)}</p>{/if}
  </section>
{/if}
{#if more}
  {#if more.text.content}
    <section>
      <h2>{words().more}</h2>
      <Content post={html(more.text.content)} />
    </section>
  {/if}
  <section>
    <h2 id={anchor ? "privacy" : undefined} tabindex="-1">
      {words().policy}
    </h2>
    {#if more.policy.content}
      {#if more.policy.updated_at}
        <p>
          {words().changed(day(more.policy.updated_at, preferences.language))}
        </p>
      {/if}
      <Content post={html(more.policy.content)} />
    {:else}
      <p>{words().noPolicy}</p>
    {/if}
  </section>
{/if}

<style>
  section {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-2);
  }

  h2 {
    font-size: inherit;
  }

  p {
    max-inline-size: var(--measure);
    color: var(--quiet);
  }

  ol {
    display: grid;
    gap: var(--space-3);
    margin: 0;
    padding-inline-start: var(--space-8);
  }

  a {
    display: grid;
    align-items: center;
    justify-self: start;
    min-block-size: 2.75rem;
    overflow-wrap: anywhere;
  }
</style>
