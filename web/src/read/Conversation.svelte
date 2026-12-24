<script lang="ts">
  import { Failure, isFailure } from "../api/failure.ts";
  import { post } from "../api/reading.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { words } from "../words/post.ts";
  import { shell } from "../words/shell.ts";
  import Post from "./Post.svelte";

  const api = getApi();
  const { store } = api;
  const { params, signal } = getPlace();
  const id = params["id"]!;
  store.hold(() => ({ posts: [id] }), signal);

  const load = () => {
    const request = post(api, id, { signal });
    // Nobody waits for it while a post from a list is already on screen.
    request.catch(() => {});
    return request;
  };
  let loading = $state.raw(load());
</script>

<div>
  <Title text={words().conversation} />
  {#if store.post(id)}
    <Post {id} />
  {:else}
    {#await loading}
      <Loading />
    {:then}
      <Empty text={explain(new Failure("missing"), preferences.language)} />
    {:catch error}
      <Empty text={explain(error, preferences.language)}>
        {#if !isFailure(error, "missing")}
          <Button main onclick={() => (loading = load())}>
            {shell().retry}
          </Button>
        {/if}
      </Empty>
    {/await}
  {/if}
</div>

<style>
  div {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
  }
</style>
