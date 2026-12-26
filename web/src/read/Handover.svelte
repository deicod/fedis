<script lang="ts">
  import { Failure } from "../api/failure.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { search as words } from "../words/search.ts";
  import { shell } from "../words/shell.ts";
  import { resultsAddress } from "./links.ts";
  import { find, leads, target } from "./target.ts";

  /**
   * Another server sends people here with a person or post from there. This only
   * opens it. Whoever comes here decides on that page what to do.
   */
  const api = getApi();
  const { address, signal } = getPlace();
  const { searchParams } = new URL(address, location.origin);
  const uri = searchParams.get("uri") ?? searchParams.get("acct") ?? "";
  const aim = target(uri, location);

  let failure = $state.raw<unknown>();
  let unknown = $state(false);

  async function open() {
    if (!aim) return;
    failure = undefined;
    try {
      const page =
        "page" in aim
          ? aim.page
          : leads(
              aim,
              await find(api, uri, aim, 1, { signal }),
              api.store,
              location,
            );
      if (signal.aborted) return;
      if (page) location.replace(page);
      else unknown = true;
    } catch (error) {
      if (!signal.aborted) failure = error;
    }
  }
  void open();
</script>

<Title text={words().handover} />
{#if !aim}
  <Empty text={words().nothing}>
    <a href="/search">{words().instead}</a>
  </Empty>
{:else if failure}
  <Empty
    text={explain(
      failure instanceof Failure ? failure : new Failure("unreachable"),
      preferences.language,
    )}
  >
    <Button onclick={open}>{shell().retry}</Button>
  </Empty>
{:else if unknown}
  <Empty text={words().unknown(uri)}>
    <a href={resultsAddress(uri)}>{words().instead}</a>
  </Empty>
{:else}
  <Loading />
{/if}
