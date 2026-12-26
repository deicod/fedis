<script lang="ts">
  import { type Snippet, tick } from "svelte";
  import type { Change, Key } from "../api/access.ts";
  import { creates } from "../api/access.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { now } from "../shell/clock.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { access as words } from "../words/access.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { exact, when } from "../words/time.ts";
  import { Access } from "./access.svelte.ts";
  import Codes from "./Codes.svelte";
  import Confirm from "./Confirm.svelte";
  import KeyName from "./KeyName.svelte";
  import Password from "./Password.svelte";
  import SignIn from "./SignIn.svelte";

  /** Everything about the person behind the profiles */
  const { signal } = getPlace();
  let asking = $state.raw<{
    passkey: boolean;
    answer: (confirmed: boolean) => void;
  }>();
  const access = new Access(
    (passkey) =>
      new Promise((answer) => {
        // Only one question fits on the screen.
        asking?.answer(false);
        asking = { passkey, answer };
      }),
  );
  const listed = $derived(access.listed);

  let failure = $state.raw<Failure>();
  /** The last login is too old to show anything. */
  let expired = $state(false);
  async function load() {
    failure = undefined;
    try {
      expired = !(await access.read({ signal }));
    } catch (error) {
      if (signal.aborted) return;
      if (!(error instanceof Failure)) throw error;
      failure = error;
    }
  }
  void load();
  const repeated = {
    email: "",
    passkey: false,
    done: (options: { signal: AbortSignal }) => access.read(options),
  };

  type Window = "passkey" | "password" | { rename: Key; name: string };
  let open = $state.raw<Window>();
  let codes = $state.raw<string[]>();
  let question = $state.raw<{
    title: string;
    text: string;
    yes: string;
    then: () => void;
  }>();

  /** Whatever was lost on the way, the page shows how things are now. */
  async function refresh() {
    await access.read({ signal }).catch(() => {});
    await tick();
  }
  function closed() {
    open = codes = undefined;
    void refresh();
  }

  /** Do it, say so and keep the focus nearby if its button is gone. */
  async function work(button: Element, step: () => Promise<void>) {
    const heading = button.closest(".group")?.querySelector("h2");
    try {
      await step();
    } catch (error) {
      // Nobody sees this page any more.
      if (signal.aborted) return;
      if (isFailure(error, "missing")) notices.show(words().gone);
      else if (isFailure(error, "refused")) notices.show(words().last);
      else notices.fail(error);
    }
    await refresh();
    if (document.activeElement === document.body) {
      heading?.focus({ preventScroll: true });
    }
  }

  function ask(
    { currentTarget }: MouseEvent,
    text: { title: string; text: string },
    yes: string,
    change: Change,
    said: string,
  ) {
    const button = currentTarget as Element;
    const step = async () => {
      await access.change(change, { signal });
      notices.show(said);
    };
    question = { ...text, yes, then: () => void work(button, step) };
  }

  /** A second request would replace the codes that the first one brings. */
  let creating = $state(false);
  function createCodes({ currentTarget }: MouseEvent) {
    const button = currentTarget as Element;
    const then = () =>
      void work(button, async () => {
        if (creating) return;
        creating = true;
        try {
          codes = await access.codes({ signal });
        } catch (error) {
          // Fedis may have replaced them, and nobody has seen the new ones.
          if (!isFailure(error, "unreachable")) throw error;
          notices.show(words().codesLost);
        } finally {
          creating = false;
        }
      });
    if (!listed!.recovery_codes) return then();
    const {
      replaceTitle: title,
      replaceText: text,
      replaceCodes: yes,
    } = words();
    question = { title, text, yes, then };
  }

  const factors = $derived(
    listed ? listed.security_keys.length + (listed.authenticator ? 1 : 0) : 0,
  );
  /** Why there can be no further passkey */
  const noMore = $derived(
    !creates ? words().oldBrowser : access.full ? words().full : undefined,
  );
  const noPassword = $derived(
    !creates
      ? words().oldBrowser
      : listed?.passkeys.length
        ? undefined
        : words().passkeyFirst,
  );

  const lone = (name: string) =>
    factors === 1 ? words().ask.lastFactor(name) : words().ask.key(name);
  const date = (time: string) => exact(time, preferences.language);
  /** Fedis knows only the hour. */
  function used(time: string): string {
    if (now() - Date.parse(time) < 3_600_000) return words().lastHour;
    return words().used(when(time, now(), preferences.language));
  }
  function may(username: string, scopes: string[]): string {
    const { rights, may } = words();
    const kinds = scopes.map((scope) => scope.split(":")[0]!);
    // The words come in the same order for every app.
    const known = Object.keys(rights).filter((kind) => kinds.includes(kind));
    const others = kinds.filter((kind) => !known.includes(kind));
    const list = new Intl.ListFormat(preferences.language);
    return may(
      username,
      list.format([...known.map((kind) => rights[kind]!), ...others]),
    );
  }
</script>

{#snippet row(name: string, hint: string, actions?: Snippet)}
  <li>
    <div>
      <bdi>{name}</bdi>
      {#if hint}<span>{hint}</span>{/if}
    </div>
    {#if actions}<div class="buttons">{@render actions()}</div>{/if}
  </li>
{/snippet}

{#snippet key(
  one: Key,
  unnamed: string,
  remove: { title: string; text: string },
)}
  {const name = $derived(one.name ?? unnamed)}
  {#snippet actions()}
    <Button
      aria-label={words().renameOne(name)}
      onclick={() => (open = { rename: one, name })}
    >
      {words().rename}
    </Button>
    <Button
      aria-label={words().removeOne(name)}
      onclick={(event) =>
        ask(
          event,
          remove,
          words().remove,
          { action: "remove_key", key: one.id },
          words().removed,
        )}
    >
      {words().remove}
    </Button>
  {/snippet}
  {@render row(
    name,
    one.created_at ? words().added(date(one.created_at)) : words().addedEarlier,
    actions,
  )}
{/snippet}

<Title text={words().title} />
{#if listed}
  <p>{words().about(listed.email)}</p>

  <div class="group">
    <h2 tabindex="-1">{words().how}</h2>
    {#if access.ways === 1}<p class="warning">{words().onlyOne}</p>{/if}
    {#if !listed.recovery_codes}
      <p class="warning">{words().noCodes}</p>
    {/if}

    <h3>{words().passkeys}</h3>
    {#if listed.passkeys.length}
      <ul>
        {#each listed.passkeys as one (one.id)}
          {@render key(
            one,
            words().unnamedPasskey,
            words().ask.key(one.name ?? words().unnamedPasskey),
          )}
        {/each}
      </ul>
    {:else}
      <p>{words().noPasskey}</p>
    {/if}
    <Button
      aria-disabled={!!noMore}
      onclick={() => noMore || (open = "passkey")}
    >
      {words().addPasskey}
    </Button>
    {#if noMore}<p>{noMore}</p>{/if}

    <h3>{words().password}</h3>
    <p>{listed.password ? words().hasPassword : words().noPassword}</p>
    {#if listed.password}
      <ul>
        {#if listed.authenticator}
          {#snippet actions()}
            <Button
              aria-label={words().removeOne(words().authenticator)}
              onclick={(event) =>
                ask(
                  event,
                  lone(words().authenticator),
                  words().remove,
                  { action: "remove_authenticator" },
                  words().removed,
                )}
            >
              {words().remove}
            </Button>
          {/snippet}
          {@render row(words().authenticator, "", actions)}
        {/if}
        {#each listed.security_keys as one (one.id)}
          {@render key(
            one,
            words().unnamedKey,
            lone(one.name ?? words().unnamedKey),
          )}
        {/each}
      </ul>
    {/if}
    <div class="buttons">
      <Button
        aria-disabled={!!noPassword}
        onclick={() => noPassword || (open = "password")}
      >
        {listed.password ? words().changePassword : words().setPassword}
      </Button>
      {#if listed.password}
        <Button
          onclick={(event) =>
            ask(
              event,
              words().ask.password,
              words().remove,
              { action: "remove_password" },
              words().removed,
            )}
        >
          {words().removePassword}
        </Button>
      {/if}
    </div>
    {#if noPassword && noPassword !== noMore}<p>{noPassword}</p>{/if}

    <h3>{words().recovery}</h3>
    <p>
      {#if listed.recovery_codes}
        {words().codesLeft(listed.recovery_codes)}
      {/if}
      {words().recoveryText}
    </p>
    <Button aria-disabled={creating} onclick={createCodes}>
      {listed.recovery_codes ? words().replaceCodes : words().createCodes}
    </Button>
  </div>

  <div class="group">
    <h2 tabindex="-1">{words().where}</h2>
    <ul>
      {#each listed.browsers as one (one.id)}
        {const name = $derived(one.name ?? words().unknownBrowser)}
        {#snippet actions()}
          <Button
            aria-label={words().endOne(name)}
            onclick={(event) =>
              ask(
                event,
                words().ask.browser(name),
                words().end,
                { action: "end_browser", browser: one.id },
                words().ended,
              )}
          >
            {words().end}
          </Button>
        {/snippet}
        {@render row(
          name,
          one.current ? words().here : used(one.used_at),
          one.current ? undefined : actions,
        )}
      {/each}
    </ul>
    {#if listed.browsers.length > 1}
      <Button
        onclick={(event) =>
          ask(
            event,
            words().ask.browsers,
            words().endAll,
            { action: "end_browsers" },
            words().ended,
          )}
      >
        {words().endAll}
      </Button>
    {/if}
  </div>

  <div class="group">
    <h2 tabindex="-1">{words().apps}</h2>
    {#if listed.apps.length}
      <ul>
        {#each listed.apps as one (`${one.app}/${one.membership}`)}
          {#snippet actions()}
            <Button
              aria-label={words().revokeOne(one.name)}
              onclick={(event) =>
                ask(
                  event,
                  words().ask.app(one.name, one.username),
                  words().revoke,
                  {
                    action: "revoke_app",
                    app: one.app,
                    membership: one.membership,
                  },
                  words().revoked,
                )}
            >
              {words().revoke}
            </Button>
          {/snippet}
          {@render row(
            one.name,
            `${may(one.username, one.scopes)}. ${one.used_at ? used(one.used_at) : words().neverUsed}`,
            actions,
          )}
        {/each}
      </ul>
      {#if listed.more_apps}<p>{words().moreApps}</p>{/if}
      <Button
        onclick={(event) =>
          ask(
            event,
            words().ask.apps,
            words().revokeAll,
            { action: "revoke_apps" },
            words().revoked,
          )}
      >
        {words().revokeAll}
      </Button>
    {:else}
      <p>{words().noApps}</p>
    {/if}
  </div>
{:else if expired}
  <div class="group">
    <p>{words().again}</p>
    <SignIn {repeated} />
  </div>
{:else if failure}
  <Empty text={explain(failure, preferences.language)}>
    <Button onclick={load}>{shell().retry}</Button>
  </Empty>
{:else}
  <Loading />
{/if}

{#if question}
  <Ask
    title={question.title}
    text={question.text}
    yes={question.yes}
    onyes={question.then}
    onclose={() => (question = undefined)}
  />
{/if}
{#if open === "passkey"}
  <KeyName
    title={words().addPasskey}
    text={words().addPasskeyText}
    button={words().create}
    done={words().passkeyAdded}
    denied={words().passkeyDenied}
    cancelled={words().noneCreated}
    work={(name, options) => access.addPasskey(name, options)}
    onclose={closed}
  />
{:else if open === "password"}
  <Password {access} onclose={closed} />
{:else if open}
  {const { rename } = $derived(open)}
  <KeyName
    title={words().renameTitle}
    name={rename.name ?? ""}
    button={words().save}
    done={words().renamed}
    denied={words().notRenamed}
    missing={words().gone}
    work={(name, options) =>
      access.change({ action: "name_key", key: rename.id, name }, options)}
    onclose={closed}
  />
{/if}
{#if codes && listed}
  <Codes {codes} email={listed.email} onclose={closed} />
{/if}
{#if asking}
  <Confirm
    {access}
    passkey={asking.passkey}
    onclose={(confirmed) => {
      const { answer } = asking!;
      asking = undefined;
      answer(confirmed);
    }}
  />
{/if}

<style>
  p {
    max-inline-size: var(--measure);
    color: var(--quiet);
  }

  .group {
    display: grid;
    gap: var(--space-4);
    justify-items: start;
    padding-block: var(--space-6);
  }

  .group + .group {
    border-block-start: 1px solid var(--rule);
  }

  h2 {
    font-size: var(--text-title);
    line-height: 1.3;
  }

  h3 {
    margin: var(--space-4) 0 0;
    font-size: var(--text-body);
  }

  .warning {
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
    color: var(--ink);
  }

  ul {
    justify-self: stretch;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2) var(--space-3);
    align-items: center;
    padding-block: var(--space-3);
    border-block-end: 1px solid var(--rule);
    overflow-wrap: anywhere;
  }

  li > :first-child {
    display: grid;
    flex: 1;
    min-inline-size: min(12rem, 100%);
  }

  bdi {
    font-weight: 600;
  }

  span {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }
</style>
