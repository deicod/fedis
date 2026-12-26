<script lang="ts">
  import { onMount, tick } from "svelte";
  import type { Instance } from "../api/entities.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { instance, person, post as load } from "../api/reading.ts";
  import type { Audience } from "../api/writing.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Icon from "../parts/Icon.svelte";
  import Menu from "../parts/Menu.svelte";
  import { postAddress } from "../read/links.ts";
  import Post from "../read/Post.svelte";
  import { typed } from "../shell/drafts.ts";
  import { entries } from "../shell/entries.ts";
  import { leave } from "../shell/leaving.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getLive, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { refusal } from "../words/files.ts";
  import { shell } from "../words/shell.ts";
  import { writing } from "../words/writing.ts";
  import { getDraft, isClosed, isWider } from "./draft.svelte.ts";
  import Files from "./Files.svelte";
  import { languages } from "./languages.ts";
  import { blank, remaining, scalars } from "./length.ts";
  import { flaw } from "./question.ts";
  import Question from "./Question.svelte";
  import Text from "./Text.svelte";
  import Unsent from "./Unsent.svelte";

  /** The rest of the text is counted from here on. */
  const SHORT = 500;
  /** Names are looked for once the keys have rested, in milliseconds. */
  const REST = 400;
  /** A screen reader hears only when one of these is reached. */
  const STEPS = [20, 100, SHORT];

  const id = $props.id();
  const api = getApi();
  const place = getPlace();
  const draft = getDraft(api);
  const { account } = api.session!.acting!;
  const words = $derived(writing());
  /** Why nothing can be published here */
  const denied = $derived(
    explain(new Failure("denied"), preferences.language, {
      profile: account.acct,
    }),
  );

  /** From the widest to the narrowest */
  const offered = $derived(draft.offered.reverse());
  const audience = $derived(offered.find((one) => one === draft.audience));
  const closed = $derived(isClosed(audience));
  const kind = $derived(audience === "direct" ? "direct" : "private");
  const tongues = $derived(
    languages(
      preferences.language,
      [draft.language, account.source.language].filter((tag) => tag !== null),
    ),
  );

  let configuration = $state.raw<Instance["configuration"]>();
  const limits = $derived(configuration?.statuses);
  const configure = async () =>
    (configuration ??= (await instance(api, { signal: place.signal }))
      .configuration);
  onMount(() => {
    // Without the limits only Fedis counts.
    configure().catch(() => {});
  });
  const left = $derived(limits ? remaining(draft.text, limits) : Infinity);
  const step = $derived(STEPS.find((count) => left < count));

  const { store } = api;
  /** The published post that somebody edits here */
  const edits = $derived(draft.edits);
  /** The post that this one answers, quotes or edits, also after a reload */
  const parent = $derived((edits ?? draft.reply ?? draft.quoted)?.id);
  store.hold(() => ({ posts: parent ? [parent] : [] }), place.signal);
  // svelte-ignore state_referenced_locally
  let sought = $state(!!parent && !!store.post(parent));
  const gone = $derived(!!parent && sought && !store.post(parent));
  /** Look whether the post is still there. Without an answer nobody knows. */
  async function seek() {
    if (!parent) return;
    try {
      await load(api, parent, { signal: place.signal });
      sought = true;
    } catch (reason) {
      sought ||= isFailure(reason, "missing");
    }
  }
  onMount(() => {
    if (!sought) void seek();
  });
  // Nobody announces the end of a post that never reached the own home.
  getLive()?.follow({ refresh: seek }, place.signal);

  /** The version of the edited post that this page knows. Null is the first. */
  const latest = $derived(edits && store.post(edits.id)?.edited_at);
  /** Somebody else has changed the post since it was opened. */
  const newer = $derived(
    !!edits &&
      !edits.sent &&
      !draft.sending &&
      latest !== undefined &&
      latest !== edits.opened.edited_at,
  );
  /** The quoted post. An edit keeps it. */
  const quoted = $derived(
    draft.quoted?.id ??
      (edits && store.post(edits.id)?.quote?.quoted_status) ??
      undefined,
  );

  const recipients = $derived(draft.recipients.map(({ acct }) => acct));
  /** The text once the keys have rested */
  let rested = $state("");
  $effect(() => {
    const { text } = draft;
    const timer = setTimeout(() => (rested = text), REST);
    return () => clearTimeout(timer);
  });
  /** People who are only named in the text and can perhaps not read it */
  const others = $derived(closed ? draft.others(rested) : []);
  /** Who is being looked up */
  let adding = $state<string>();

  /** Who can read the text now that its audience is wider */
  let wider = $state<Exclude<Audience, "direct">>();
  /** What to know about the readers now */
  const readers = $derived([
    ...(wider ? [words.wider[wider]] : []),
    ...(audience && draft.reply && isWider(audience, draft.reply.audience)
      ? [words.widerThanParent]
      : []),
    ...(audience &&
    isClosed(draft.quoted?.audience) &&
    isWider(audience, draft.quoted!.audience)
      ? [words.widerThanQuoted]
      : []),
  ]);
  const { files } = draft;
  /** Whether this member may add files. Fedis checks each one again. */
  const uploads = $derived(
    api.allows("upload_media") && limits?.max_media_attachments !== 0,
  );
  /** What keeps the files from going with the post right now */
  const stuck = $derived.by(() => {
    if (files.adding) return words.pending;
    const steps = files.list.map(({ step }) => step);
    if (steps.includes("failed")) return words.failed;
    if (steps.some((step) => step !== "ready")) return words.pending;
    const most = configuration?.media_attachments?.description_limit;
    const over =
      Math.max(...files.list.map((one) => scalars(one.description))) -
      (most ?? Infinity);
    return over > 0 ? words.descriptionTooLong(over) : undefined;
  });
  let picker = $state<HTMLInputElement>()!;
  let letter = $state<HTMLElement>();
  /** Files are held above the page. */
  let hovering = $state(false);
  /** The files that stay out and why */
  let refused = $state.raw<{ names: string; text: string }[]>([]);

  type Part = "audience" | "warning" | "text" | "files" | "poll";
  /** What to correct before Fedis is asked */
  let wrong = $state<{
    part: Part;
    text: string;
    /** Which of several fields */
    at?: number;
  }>();
  let error = $state<string>();
  /** The post that Fedis has made from an earlier version */
  let earlier = $state<string>();
  let asking = $state(false);
  let button: HTMLElement;
  const parts: Partial<Record<Part, HTMLElement>> = {};

  $effect(() => draft.save());

  function address(next: Audience) {
    wider =
      next !== "direct" &&
      audience &&
      !blank(draft.text) &&
      isWider(next, audience)
        ? next
        : undefined;
    draft.address(next);
    wrong = undefined;
  }

  async function add(name: string) {
    if (adding) return;
    const { activeElement: pressed } = document;
    adding = name;
    wrong = error = undefined;
    try {
      const found = await person(api, name, { signal: place.signal });
      if (!found) wrong = { part: "text", text: words.unknown(name) };
      // The text may have changed since.
      else if (draft.others(draft.text).includes(name)) {
        const { id, acct } = found;
        draft.recipients = [...draft.recipients, { id, acct }];
      }
    } catch (reason) {
      if (reason instanceof Failure) {
        error = explain(reason, preferences.language, { draft: true });
      }
    } finally {
      adding = undefined;
      await tick();
      // Whoever has gone on in the meantime keeps the focus.
      const { activeElement: now, body } = document;
      if (now === pressed || now === body) parts.text?.focus();
    }
  }

  function remove(id: string) {
    draft.recipients = draft.recipients.filter((one) => one.id !== id);
    parts.text?.focus();
  }

  /** Publish it on its own. The names in the text stay. */
  function detach() {
    draft.detach();
    wrong = error = undefined;
    if (place.address !== entries.write) return location.replace(entries.write);
    parts.text?.focus();
  }

  async function attach(added: File[]) {
    if (!added.length || draft.sending) return;
    error = undefined;
    refused = [];
    if (wrong?.part === "files") wrong = undefined;
    try {
      if (!api.allows("upload_media")) throw new Failure("denied");
      const accepted = configure().then(({ statuses, media_attachments }) => ({
        limits: media_attachments,
        most: statuses.max_media_attachments,
      }));
      const reasons = await files.add(added, accepted);
      if (!reasons.length) return;
      const { limits, most } = await accepted;
      refused = reasons.map(([reason, names]) => ({
        names: names.join(", "),
        text: refusal(reason, { ...limits, most }),
      }));
    } catch (reason) {
      if (!(reason instanceof Failure)) return;
      const { language } = preferences;
      error = explain(reason, language, { profile: account.acct, draft: true });
    }
  }

  function paste(event: ClipboardEvent) {
    const data = event.clipboardData;
    // Office programs add a picture of the text they copy.
    if (!data?.files.length) return;
    if (data.getData("text/plain") && data.getData("text/html")) return;
    event.preventDefault();
    void attach([...data.files]);
  }

  /** Take files that are dropped anywhere. The browser would open them. */
  function hover(event: DragEvent) {
    const data = event.dataTransfer;
    if (!data?.types.includes("Files") || !letter?.checkVisibility()) return;
    event.preventDefault();
    data.dropEffect = "copy";
    hovering = event.type === "dragover";
    if (event.type === "drop") void attach([...data.files]);
  }

  async function warn() {
    draft.warned = !draft.warned;
    if (wrong?.part === "warning") wrong = undefined;
    await tick();
    if (draft.warned) parts.warning?.focus();
  }

  async function ask() {
    if (files.any) return;
    draft.ask();
    refused = [];
    if (wrong?.part === "poll") wrong = undefined;
    await tick();
    if (draft.asked) parts.poll?.querySelector("input")?.focus();
  }

  function check(): typeof wrong {
    if (!audience) return { part: "audience", text: words.noAudience };
    if (draft.warned) {
      if (blank(draft.warning)) {
        return { part: "warning", text: words.noWarning };
      }
      const over =
        scalars(draft.warning) - (limits?.max_spoiler_characters ?? Infinity);
      if (over > 0) return { part: "warning", text: words.tooLong(over) };
    }
    if (draft.unwritten(draft.text)) {
      return { part: "text", text: words.noText };
    }
    if (audience === "direct" && !recipients.length && !edits) {
      return { part: "text", text: words.noRecipient };
    }
    if (left < 0) return { part: "text", text: words.tooLong(-left) };
    const found =
      draft.asked &&
      draft.asksAnew &&
      flaw(draft.question, configuration?.polls);
    if (found) {
      const { at, reason, over } = found;
      const text =
        reason === "long" ? words.tooLong(over) : words.flaws[reason];
      return { part: "poll", text, at };
    }
    if (stuck) return { part: "files", text: stuck };
    return edits && draft.empty
      ? { part: "text", text: words.unchanged }
      : undefined;
  }

  async function post() {
    if (draft.sending) return;
    error = earlier = undefined;
    refused = [];
    wrong = check();
    if (wrong || !audience) {
      await tick();
      const { part, at } = wrong!;
      const node = parts[part];
      const fields = [
        ...(node?.querySelectorAll<HTMLElement>("input, select") ?? []),
      ];
      (at === undefined ? node : fields.at(at))?.focus();
      return;
    }
    // The fields rest until Fedis has answered. The button keeps the focus.
    button.focus();
    /** Whoever has gone on reading in the meantime stays there. */
    const left = () =>
      place.signal.aborted ||
      location.pathname + location.search !== place.address;
    const people = recipients;
    try {
      if (edits) {
        const page = postAddress(account.acct, edits.id);
        const saved = await draft.revise(latest);
        if (saved && !left()) await leave(page);
        // The page itself tells of a newer version.
        if (saved || left()) {
          notices.show(saved ? writing().saved : writing().newer);
        }
        return;
      }
      const published = await draft.publish(audience);
      const page = postAddress(account.acct, published.id);
      if (published.earlier) {
        earlier = page;
        if (left()) notices.show(writing().earlier);
      } else {
        wider = undefined;
        if (!left()) location.replace(page);
        notices.show(
          published.audience === "direct"
            ? writing().sent(people)
            : writing().posted[published.audience],
        );
      }
    } catch (reason) {
      const situation = { profile: account.acct, draft: true };
      if (reason instanceof Failure) {
        error = explain(reason, preferences.language, situation);
        // The post may have gone in the meantime. Then its place says so.
        if (reason.kind === "refused") void seek();
        if (reason.kind === "missing" && edits) sought = true;
      }
      // Another profile cancels the request before this page is gone.
      if (left() || !error) notices.fail(reason, situation);
    }
  }

  async function discard() {
    const page = edits && postAddress(account.acct, edits.id);
    draft.clear();
    if (page) return leave(page);
    // The address may still name a post to answer.
    if (place.address !== entries.write) return location.replace(entries.write);
    wrong = wider = error = earlier = undefined;
    refused = [];
    await tick();
    parts.text?.focus();
  }
</script>

{#snippet problem(part: Part)}
  {#if wrong?.part === part}
    <p id="{id}-{part}-error" class="error" role="alert">{wrong.text}</p>
  {/if}
{/snippet}

<svelte:window
  ondragover={hover}
  ondrop={hover}
  ondragleave={(event) => {
    if (!event.relatedTarget) hovering = false;
  }}
/>
<Title
  text={edits
    ? words.edit
    : draft.reply
      ? words.replyTo(draft.reply.acct)
      : draft.quoted
        ? words.quoteOf(draft.quoted.acct)
        : shell().write}
/>
{#if offered.length}
  {#if gone}
    <p class="unsure" role="status">
      {edits
        ? words.editedGone
        : draft.reply
          ? words.parentGone
          : words.quotedGone}
    </p>
    <Button aria-disabled={draft.sending} onclick={detach}>
      {edits ? words.postAnew : words.detach}
    </Button>
  {:else if draft.reply && store.post(draft.reply.id)}
    <div class="parent">
      <Post id={draft.reply.id} part="answered" />
    </div>
  {/if}
{/if}
{#if offered.length}
  <div
    class={["letter", { closed, hovering }]}
    aria-busy={draft.sending}
    bind:this={letter}
    onpaste={paste}
  >
    <div
      class="fields"
      inert={draft.sending}
      oninput={() => (wrong = undefined)}
    >
      <div class="head" id="{id}-head">
        <span>{words.from} <bdi>@{account.acct}</bdi></span>
        {#if edits && audience}
          <span class={["trigger", { limited: closed }]}>
            <Icon name={audience} />{words.to[audience]}
          </span>
        {:else}
          <span
            class="to"
            {@attach (node) => {
              parts.audience = node.querySelector("button")!;
            }}
          >
            <Menu label={words.audience}>
              {#snippet trigger()}
                <span class={["trigger", { limited: closed }]}>
                  {#if audience}<Icon name={audience} />{/if}
                  {audience ? words.to[audience] : words.choose}
                  <Icon name="more" />
                </span>
              {/snippet}
              {#each offered as one (one)}
                <button
                  type="button"
                  aria-current={one === audience ? "true" : undefined}
                  onclick={() => address(one)}
                >
                  <Icon name={one} />
                  <span class="choice">
                    <strong>{words.names[one]}</strong>
                    <span>{words.readers[one]}</span>
                  </span>
                </button>
              {/each}
            </Menu>
          </span>
        {/if}
      </div>
      {#if edits}<p class="hint">{words.audienceStays}</p>{/if}
      {@render problem("audience")}
      <p class="wider" role="status">{readers.join(" ")}</p>
      {#if edits}
        {#if audience === "direct" && recipients.length}
          <div class="people" id="{id}-people">
            <span>{words.recipients.direct}</span>
            {#each recipients as acct (acct)}<bdi>@{acct}</bdi>{/each}
          </div>
        {/if}
      {:else if closed && (audience === "direct" || recipients.length)}
        <div class="people" id="{id}-people">
          <span>
            {words.recipients[kind]}
          </span>
          {#each draft.recipients as { id, acct } (id)}
            <Button aria-label={words.remove(acct)} onclick={() => remove(id)}>
              <span class="person">
                <bdi>@{acct}</bdi><Icon name="close" />
              </span>
            </Button>
          {:else}
            <span class="hint">{words.nobody}</span>
          {/each}
        </div>
      {/if}

      {#if draft.warned}
        <Field
          label={words.warning}
          hint={words.warningHint}
          error={wrong?.part === "warning" ? wrong.text : undefined}
        >
          {#snippet control(attributes)}
            <input
              {...attributes}
              lang={draft.language}
              dir="auto"
              autocomplete="off"
              bind:value={draft.warning}
              {@attach (node) => {
                parts.warning = node;
              }}
            />
          {/snippet}
        </Field>
      {/if}
      <Text
        aria-label={words.text}
        placeholder={words.prompt}
        aria-describedby="{id}-head {id}-people {id}-text-error {id}-left"
        aria-invalid={wrong?.part === "text" ? true : undefined}
        lang={draft.language}
        bind:value={draft.text}
        onsend={() => void post()}
        {@attach (node: HTMLTextAreaElement) => {
          parts.text = place.start = node;
        }}
      />
      {@render problem("text")}
      <div class={["named", { others: others.length }]}>
        <p class="wider" role="status">
          {others.length ? words.onlyNamed[kind] : ""}
        </p>
        {#each others as name (name)}
          {#if edits}
            <bdi class="hint">@{name}</bdi>
          {:else}
            <Button aria-disabled={!!adding} onclick={() => add(name)}>
              {adding === name ? words.adding(name) : words.add(name)}
            </Button>
          {/if}
        {/each}
      </div>
      <p id="{id}-left" class={{ left: true, error: left < 0 }}>
        {#if left < 0}
          {words.over(-left)}
        {:else if left < SHORT}
          {words.left(left)}
        {/if}
      </p>
      <p class="unseen" role="status">
        {#if left < 0}{words.over(-left)}{:else if step}{words.fewer(step)}{/if}
      </p>

      <div
        class={{ none: !files.list.length }}
        role="group"
        aria-label={words.files}
        aria-describedby="{id}-files-error"
        tabindex="-1"
        {@attach (node) => {
          parts.files = node;
        }}
      >
        <Files
          {files}
          {configuration}
          profile={account.acct}
          language={draft.language}
          onempty={() => parts.text?.focus()}
        />
      </div>
      {#if wrong?.part === "files" && stuck}
        <p id="{id}-files-error" class="error" role="alert">{stuck}</p>
      {/if}

      {#if draft.asked}
        <div
          role="group"
          aria-label={words.poll}
          {@attach (node) => {
            parts.poll = node;
          }}
        >
          <Question
            bind:question={draft.question}
            limits={configuration?.polls}
            language={draft.language}
            wrong={wrong?.part === "poll" ? wrong : undefined}
          />
        </div>
      {/if}

      <!-- It stands here as well if the poll was removed. -->
      <p class="wider" role="status">
        {draft.losesVotes ? words.losesVotes : ""}
      </p>

      {#if quoted && store.post(quoted)}
        <div class="parent quoted">
          <Post id={quoted} part="quoting" />
        </div>
        {#if draft.quoted?.decides}
          <p class="hint">{words.decides(draft.quoted.acct)}</p>
        {/if}
      {/if}

      <div class="options">
        {#if uploads}
          <input
            type="file"
            multiple
            hidden
            accept="image/*,audio/wav,.wav"
            bind:this={picker}
            onchange={() => {
              void attach([...picker.files!]);
              // The same file can be chosen again.
              picker.value = "";
            }}
          />
          <Button
            aria-disabled={draft.asked}
            aria-describedby="{id}-either"
            onclick={() => {
              if (!draft.asked) picker.click();
            }}
          >
            {words.addFiles}
          </Button>
        {/if}
        <Button
          aria-expanded={draft.asked}
          aria-disabled={files.any}
          aria-describedby="{id}-either"
          onclick={ask}
        >
          {draft.asked ? words.removePoll : words.addPoll}
        </Button>
        {#if (draft.asked && uploads) || files.any}
          <p id="{id}-either" class="hint either">{words.either}</p>
        {/if}
        <Button aria-expanded={draft.warned} onclick={warn}>
          {draft.warned ? words.removeWarning : words.addWarning}
        </Button>
        <Field label={words.sensitive}>
          {#snippet control(attributes)}
            <input
              {...attributes}
              type="checkbox"
              bind:checked={draft.sensitive}
            />
          {/snippet}
        </Field>
        <Field label={words.language}>
          {#snippet control(attributes)}
            <select {...attributes} bind:value={draft.language}>
              {#if edits && !edits.opened.language}
                <option value="">{words.noLanguage}</option>
              {/if}
              <optgroup label={words.yours}>
                {#each tongues.yours as { tag, name } (tag)}
                  <option value={tag}>{name}</option>
                {/each}
              </optgroup>
              <optgroup label={words.others}>
                {#each tongues.others as { tag, name } (tag)}
                  <option value={tag}>{name}</option>
                {/each}
              </optgroup>
            </select>
          {/snippet}
        </Field>
        {#if !closed && !edits}
          <Field label={words.quotes}>
            {#snippet control(attributes)}
              <select {...attributes} bind:value={draft.quotes}>
                <option value="public">{words.quotePolicies.public}</option>
                <option value="manual">{words.quotePolicies.manual}</option>
                <option value="nobody">{words.quotePolicies.nobody}</option>
              </select>
            {/snippet}
          </Field>
        {/if}
      </div>
    </div>

    {#each refused as { names, text } (text)}
      <p class="error" role="alert"><bdi>{names}</bdi>: {text}</p>
    {/each}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    {#if earlier}
      <p class="unsure" role="alert">
        {words.earlier}
        <a href={earlier}>{words.showEarlier}</a>
      </p>
    {:else if newer && edits}
      <p class="unsure" role="alert">
        {words.newer}
        <a href={postAddress(account.acct, edits.id)}>{words.showNewer}</a>
      </p>
    {:else if (draft.sent ?? edits?.sent) && !draft.sending}
      <p class="unsure" role="status">
        {edits ? words.unsaved : words.unsure}
      </p>
    {/if}
    <div class="end">
      {#if edits && draft.empty}
        <Button onclick={discard}>{words.leaveEdit}</Button>
      {:else if !draft.empty && !draft.sending}
        <Button onclick={() => (asking = true)}>
          {edits ? words.discardEdit : words.discard}
        </Button>
      {/if}
      <span
        {@attach (node) => {
          button = node.querySelector("button")!;
        }}
      >
        <Button main aria-disabled={draft.sending} onclick={post}>
          {#if draft.sending}
            {edits ? words.saving : words.posting}
          {:else if edits}
            {newer ? words.saveAnyway : words.save}
          {:else}
            {audience === "direct"
              ? words.send(recipients)
              : audience
                ? words.post[audience]
                : words.postUndecided}
          {/if}
        </Button>
      </span>
    </div>
  </div>
{:else if draft.empty}
  <Empty text={denied} />
{:else}
  <Unsent
    reason={denied}
    text={typed(draft)}
    ondiscard={() => (asking = true)}
  />
{/if}
{#if asking}
  <Ask
    title={`${edits ? words.discardEdit : words.discard}?`}
    text={edits ? words.discardEditText : words.discardText}
    yes={edits ? words.discardEdit : words.discard}
    no={words.keep}
    onyes={discard}
    onclose={() => (asking = false)}
  />
{/if}

<style>
  /* Public writing sits open on the page. */
  .letter {
    display: grid;
    gap: var(--space-4);
    margin-block-start: var(--space-4);
    padding-block: var(--space-4);
    border-block: 1px solid var(--edge);
  }

  /* A frame closes around everything for a limited audience. */
  .closed {
    padding: var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
  }

  .hovering {
    outline: 3px dashed var(--pine);
    outline-offset: var(--space-2);
  }

  .fields {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0 var(--space-4);
    overflow-wrap: anywhere;
  }

  .head bdi {
    font-weight: 600;
  }

  .trigger {
    --icon: 1.25rem;
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-block-size: 2.75rem;
    color: var(--pine);
    font-weight: 600;
  }

  .limited {
    color: var(--heather);
  }

  .choice {
    max-inline-size: 18rem;
    margin-inline-start: var(--space-3);

    span {
      display: block;
      color: var(--quiet);
      font-size: var(--text-hint);
    }
  }

  [aria-current] strong {
    text-decoration: underline;
  }

  .parent {
    max-block-size: 40dvh;
    overflow-y: auto;
    margin-block-start: var(--space-4);
    padding-inline-start: var(--space-4);
    border-inline-start: 3px solid var(--rule);
  }

  .quoted {
    margin-block-start: 0;
  }

  .people,
  .others {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    overflow-wrap: anywhere;
  }

  .named:not(.others),
  .none {
    margin-block-start: calc(-1 * var(--space-3));
  }

  .person {
    --icon: 1rem;
    display: flex;
    align-items: center;
    gap: var(--space-2);
  }

  .hint {
    overflow-wrap: anywhere;
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  p {
    font-size: var(--text-hint);
  }

  .wider,
  .unsure {
    color: var(--resin);
  }

  .left {
    color: var(--quiet);
  }

  .left:empty {
    display: none;
  }

  /* It stays in place, so that a screen reader notices its text. */
  .wider:empty {
    margin-block-start: calc(-1 * var(--space-3));
  }

  .error {
    color: var(--clay);
  }

  .unseen {
    position: absolute;
    clip-path: inset(50%);
  }

  .options {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(14rem, 100%), 1fr));
    align-items: center;
    gap: var(--space-3) var(--space-4);
    padding-block-start: var(--space-3);
    border-block-start: 1px solid var(--rule);
  }

  .either {
    grid-column: 1 / -1;
  }

  .options > :global(button) {
    justify-self: start;
  }

  .end {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: end;
    gap: var(--space-3);
  }
</style>
