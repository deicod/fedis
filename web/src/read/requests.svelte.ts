import { SvelteMap, SvelteSet } from "svelte/reactivity";
import type { Connection, Options } from "../api/connection.svelte.ts";
import { isFailure } from "../api/failure.ts";
import type { Page } from "../api/reading.ts";
import {
  decide,
  type Decision,
  newest,
  type Request,
  requests,
} from "../api/requests.ts";
import type { Needs } from "../api/store.ts";
import type { Kind } from "./feed.svelte.ts";

/** The people who wait for a decision, as Fedis listed them */
export class Requests implements Kind {
  /** A colleague can decide or the sender delete a post. */
  readonly fleeting = true;
  readonly #api: Connection;
  readonly #limit: number;
  readonly #requests = new SvelteMap<string, Request>();
  #arrived: string[] = [];
  /** Somebody has decided about these. Their IDs never return. */
  readonly #decided = new SvelteSet<string>();

  constructor(api: Connection, limit = 40) {
    this.#api = api;
    this.#limit = limit;
  }

  readonly first = async (api: Connection, options: Options): Promise<Page> => {
    const page = await this.page(api, newest(this.#limit), options);
    // No list has this page yet.
    this.#arrived = page.ids;
    return page;
  };

  readonly page = (
    api: Connection,
    path: string,
    options?: Options,
  ): Promise<Page> =>
    requests(
      api,
      path,
      (found) => {
        for (const request of found) this.#requests.set(request.id, request);
      },
      options,
    );

  /** Undefined if nobody has to decide about it any more */
  get(id: string): Request | undefined {
    const request = this.#requests.get(id);
    return request &&
      !this.#decided.has(id) &&
      !this.#api.store.blocked(request.person)
      ? request
      : undefined;
  }

  existing(_: Connection, ids: string[]): string[] {
    return ids.filter((id) => this.get(id));
  }

  /** Forget all requests but these and tell what they refer to. */
  keep(ids: string[]): Needs {
    for (const id of [...this.#requests.keys()]) {
      if (!ids.includes(id) && !this.#arrived.includes(id)) {
        this.#requests.delete(id);
      }
    }
    const rest = [...this.#requests.values()];
    return {
      posts: rest.flatMap(({ post }) => post ?? []),
      people: rest.map(({ person }) => person),
    };
  }

  /** False if the request was gone already. It leaves the list either way. */
  async decide({ id }: Request, decision: Decision): Promise<boolean> {
    try {
      await decide(this.#api, id, decision);
    } catch (error) {
      if (!isFailure(error, "missing")) throw error;
      this.#decided.add(id);
      return false;
    }
    this.#decided.add(id);
    return true;
  }
}
