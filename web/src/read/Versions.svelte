<script lang="ts">
  import type { Post } from "../api/entities.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { history } from "../api/reading.ts";
  import Button from "../parts/Button.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { words } from "../words/post.ts";
  import { shell } from "../words/shell.ts";
  import { exact } from "../words/time.ts";
  import Content from "./Content.svelte";
  import Media from "./Media.svelte";

  interface Props {
    post: Post;
    onclose: () => void;
  }
  let { post, onclose }: Props = $props();
  const api = getApi();
  const { signal } = getPlace();

  const load = () =>
    // The page already shows the last version. The one before it comes first.
    history(api, post.id, { signal }).then((all) => all.slice(0, -1).reverse());
  let loading = $state.raw(load());
  const failure = (error: unknown) =>
    error instanceof Failure ? error : new Failure("unreachable");
</script>

<Dialog title={words().versions} {onclose}>
  {#await loading}
    <Loading />
  {:then versions}
    <ol>
      {#each versions as version, index (index)}
        <li>
          <h3>{exact(version.created_at, preferences.language)}</h3>
          {#if version.spoiler_text}
            <p class="warning">{version.spoiler_text}</p>
          {/if}
          <!-- Fedis names mentioned people only for the post as a whole. -->
          <Content
            post={{
              ...post,
              content: version.content,
              language: version.language,
            }}
          />
          {#if version.poll}
            <ul aria-label={words().poll}>
              {#each version.poll.options as { title }, index (index)}
                <li><bdi>{title}</bdi></li>
              {/each}
            </ul>
          {/if}
          {#if version.media_attachments.length}
            <Media
              files={version.media_attachments}
              restricted={post.visibility === "private" ||
                post.visibility === "direct"}
              sensitive={version.sensitive}
              own={false}
            />
          {/if}
        </li>
      {/each}
    </ol>
  {:catch error}
    <Empty text={explain(failure(error), preferences.language)}>
      {#if !isFailure(error, "missing")}
        <Button onclick={() => (loading = load())}>{shell().retry}</Button>
      {/if}
    </Empty>
  {/await}
</Dialog>

<style>
  ol {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  ol > li {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
    padding-block: var(--space-4);
    border-block-start: 1px solid var(--rule);
  }

  h3 {
    margin: 0;
    color: var(--quiet);
    font-size: var(--text-hint);
    font-weight: inherit;
  }

  ul {
    margin: 0;
    padding-inline-start: var(--space-6);
  }

  .warning {
    color: var(--resin);
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
  }
</style>
