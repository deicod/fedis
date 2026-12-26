<script lang="ts" module>
  /** Whom a change is about */
  export type About =
    | { kind: "invite" }
    | { kind: "leave" }
    | {
        kind: "member";
        membership: string;
        /** It stays, even if somebody has removed the member since. */
        name: string;
      };
</script>

<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import type { Effect as Done, Member, Role } from "../api/team.ts";
  import Button from "../parts/Button.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { goOn } from "../shell/acting.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { rights } from "../words/rights.ts";
  import { shell } from "../words/shell.ts";
  import { signingIn } from "../words/signing-in.ts";
  import { team as words } from "../words/team.ts";
  import { Attempt } from "./attempt.svelte.ts";
  import Effect from "./Effect.svelte";
  import { adjustable, meaning, type Permission } from "./rights.ts";
  import type { Team, Wanted } from "./team.svelte.ts";

  /** Chooses a change, compares before and after and only then makes it. */
  interface Props {
    team: Team;
    about: About;
    onclose: () => void;
  }
  let { team, about: subject, onclose }: Props = $props();
  /** The page forgets it on closing, while an answer can still be on its way. */
  const about = untrack(() => subject);
  const api = getApi();
  const { signal } = getPlace();
  const profile = api.mine!.account.acct;

  /** Null once somebody has closed the dialog. An answer can still arrive. */
  let body: HTMLElement | null;
  const attempt = new Attempt(() => body ?? undefined);
  let wanted = $state.raw<Wanted>();
  /** What the change would do, or has done if that turned out differently */
  let effect = $state.raw<Done>();
  let differs = $state(false);
  /** A result that belongs into this dialog */
  let said = $state("");

  let handle = $state("");
  let role = $state<Role>("editor");
  /** The person in the form, which can still change while Fedis compares */
  const typed = $derived(`@${handle.trim().replace(/^@/, "")}`);
  /** The person who gets the invitation */
  const invited = $derived(wanted?.action === "invite" ? wanted.handle : "");

  /** A change concerns one other person, this one or both. */
  const name = (membership: string | null) =>
    !membership
      ? invited
      : membership === api.mine?.membership || about.kind !== "member"
        ? words().you
        : about.name;

  const { me } = $derived(team);
  const member = $derived(
    team.roster?.members.find(
      (one) => about.kind === "member" && one.membership === about.membership,
    ),
  );
  const has = (permission: string) => me?.permissions.includes(permission);
  /** Another owner can only be changed by somebody who may appoint owners. */
  const permitted = $derived(
    !!member &&
      has("manage_memberships") &&
      (member.role !== "owner" || has("transfer_ownership")),
  );
  const promotes = $derived(
    permitted && has("transfer_ownership") && member!.active,
  );
  /** Handing over would end the exceptions that somebody has set for this owner. */
  const handsOver = $derived(
    promotes &&
      member!.role !== "owner" &&
      !Object.values(me!.exceptions).includes(false),
  );
  const title = $derived(
    about.kind === "invite"
      ? words().invite
      : about.kind === "leave"
        ? words().leaveOf(profile)
        : about.name,
  );
  const yes = $derived(
    wanted?.action === "invite"
      ? words().inviteAs(invited, signingIn().roles[wanted.role])
      : wanted?.action === "leave"
        ? words().leave
        : words().confirm,
  );

  onMount(async () => {
    await tick();
    if (about.kind === "leave") await compare({ action: "leave" });
    else body?.querySelector("input")?.focus();
  });

  const texts = (wanted: Wanted) => ({
    denied: words().denied(profile),
    refused: {
      invite: words().already("handle" in wanted ? wanted.handle : ""),
      leave: words().lastOwner,
      change: words().impossible,
      exception: words().impossible,
    }[wanted.action],
    missing:
      wanted.action === "invite"
        ? words().nobody(wanted.handle)
        : words().vanished,
  });

  /** The button that was pressed is gone, so begin at the text. */
  async function begin() {
    await tick();
    if (!body) return;
    body.focus();
    body.closest("dialog")!.scrollTop = 0;
  }

  async function compare(next: Wanted) {
    said = "";
    differs = false;
    const known = await attempt.run(async (options) => {
      effect = await team.preview(next, options);
      wanted = next;
    }, texts(next));
    if (known) await begin();
    // Without another login there is nothing to show.
    else if (about.kind === "leave" && !attempt.problem) close();
  }

  async function confirm() {
    const before = effect!;
    const { action } = wanted!;
    const handsOver = "operation" in wanted! && wanted.operation === "transfer";
    let result = before;
    const done = await attempt.run(async (options) => {
      result = await team.apply(wanted!, options);
    }, texts(wanted!));
    if (!done) {
      // Perhaps only the answer got lost.
      await team.look({ signal }).catch(() => {});
      return;
    }
    if (action === "leave") {
      close();
      return goOn(api, words().left(profile));
    }
    // Handing over also changes what this person can do here.
    if (handsOver) await api.update().catch(() => {});
    await team.look({ signal }).catch(() => {});
    differs = JSON.stringify(result.changes) !== JSON.stringify(before.changes);
    if (differs) {
      effect = result;
      wanted = undefined;
      return begin();
    }
    if (action === "invite") {
      const person = invited;
      close();
      return notices.show(words().invited(person));
    }
    if (member && team.owns) {
      back();
      said = words().done;
    } else {
      close();
      // Their own new role explains itself.
      if (!handsOver) notices.show(words().done);
    }
  }

  function back() {
    attempt.cancel();
    wanted = effect = undefined;
    differs = false;
    void begin();
  }

  /** Closing it properly returns the focus. */
  const close = () => body?.closest("dialog")?.close();

  const change = (operation: Role | "transfer" | "remove") =>
    compare({
      action: "change",
      membership: member!.membership,
      operation,
    });

  const except = (
    permission: Permission,
    setting: "allow" | "deny" | "inherit",
  ) =>
    compare({
      action: "exception",
      membership: member!.membership,
      permission,
      setting,
    });

  const ROLES = ["editor", "manager", "owner"] as const;
</script>

{#snippet permission(one: Permission, member: Member)}
  {const { abilities, without } = $derived(meaning(one, member))}
  {const what = $derived(abilities.map((a) => rights().can[a]).join("; "))}
  {const allowed = $derived(member.permissions.includes(one))}
  {const setting = $derived(
    one in member.exceptions ? "inherit" : allowed ? "deny" : "allow",
  )}
  <li data-permission={one}>
    <div>
      <span class="what">
        <strong>{allowed ? words().may : words().mayNot}</strong>
        {what}
      </span>
      {#if one in member.exceptions || (allowed && without.length)}
        <span>
          {[
            ...(one in member.exceptions ? [words().byException] : []),
            ...(allowed && without.length
              ? [
                  words().needs(
                    without
                      .flatMap((other) => meaning(other, member).abilities[0]!)
                      .map((ability) => rights().can[ability])
                      .join("; "),
                  ),
                ]
              : []),
          ].join(". ")}
        </span>
      {/if}
    </div>
    {#if permitted}
      <Button
        aria-label={words().labelled(words()[setting], what)}
        onclick={() => except(one, setting)}
      >
        {words()[setting]}
      </Button>
    {/if}
  </li>
{/snippet}

<Dialog {title} {onclose}>
  <div class="body" tabindex="-1" bind:this={body}>
    {#if effect}
      {#if differs}<p role="alert">{words().differs}</p>{/if}
      <Effect {effect} {name} />
      {#if wanted?.action === "leave"}
        <p>{words().leaveText}</p>
      {:else if wanted && wanted.action !== "invite"}
        <p>{words().apps}</p>
      {/if}
    {:else if about.kind === "invite"}
      <form
        id="invite"
        onsubmit={(event) => {
          event.preventDefault();
          void compare({ action: "invite", handle: typed, role });
        }}
      >
        <Field
          label={words().handle}
          hint={words().handleHint}
          error={attempt.problem?.text}
        >
          {#snippet control(attributes)}
            <input
              {...attributes}
              required
              maxlength="100"
              autocomplete="off"
              autocapitalize="none"
              spellcheck="false"
              bind:value={handle}
            />
          {/snippet}
        </Field>
        <Field label={words().role} hint={words().roles[role]}>
          {#snippet control(attributes)}
            <select {...attributes} bind:value={role}>
              {#each ["editor", "manager"] as const as one (one)}
                <option value={one}>{signingIn().roles[one]}</option>
              {/each}
            </select>
          {/snippet}
        </Field>
        <div class="buttons">
          <Button main type="submit">{words().next}</Button>
        </div>
      </form>
    {:else if member}
      <p role="status">{said}</p>
      {#if !member.active}<p class="warning">{words().disabled}</p>{/if}
      <h3>{words().now(signingIn().roles[member.role])}</h3>
      <p>{words().roles[member.role]}</p>
      {#if member.current}
        <p>{words().own}</p>
      {:else if !permitted}
        <p>{words().noChange}</p>
      {:else}
        <div class="buttons">
          {#each ROLES as one (one)}
            {#if one !== member.role && (one !== "owner" || promotes)}
              <Button onclick={() => change(one)}>{words().make[one]}</Button>
            {/if}
          {/each}
          {#if handsOver}
            <Button onclick={() => change("transfer")}>
              {words().transfer}
            </Button>
          {/if}
          <Button onclick={() => change("remove")}>{words().remove}</Button>
        </div>
        {#if handsOver}<p>{words().transfer}: {words().transferText}</p>{/if}
        {#if Object.keys(member.exceptions).length}
          <p>{words().clears}</p>
        {/if}
      {/if}
      <h3>{words().what}</h3>
      <ul>
        {#each adjustable(member.role) as one (one)}
          {@render permission(one, member)}
        {/each}
      </ul>
    {:else if about.kind === "member"}
      <p>{words().vanished}</p>
    {/if}

    {#if attempt.problem && (effect || about.kind !== "invite")}
      <p class="problem" role="alert">{attempt.problem.text}</p>
    {/if}
    {#if effect}
      <div class="buttons end">
        <Button onclick={about.kind === "leave" ? close : back}>
          {about.kind === "leave" ? shell().cancel : words().back}
        </Button>
        {#if wanted}<Button main onclick={confirm}>{yes}</Button>{/if}
      </div>
    {/if}
    {#if attempt.running}<Loading />{/if}
  </div>
</Dialog>

<style>
  .body,
  form {
    display: grid;
    gap: var(--space-4);
  }

  .body:focus {
    outline: none;
  }

  p {
    color: var(--quiet);
  }

  p:empty {
    display: none;
  }

  .problem {
    color: var(--clay);
  }

  .warning {
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
    color: var(--ink);
  }

  h3 {
    margin: 0;
    font-size: var(--text-body);
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2) var(--space-3);
    align-items: center;
    padding-block: var(--space-2);
    border-block-end: 1px solid var(--rule);
  }

  li > div {
    display: grid;
    flex: 1;
    min-inline-size: min(12rem, 100%);
  }

  span {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .what {
    color: var(--ink);
    font-size: inherit;
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  .end {
    justify-content: end;
  }
</style>
