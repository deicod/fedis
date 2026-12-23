/** What a person chose for this browser. It says nothing about who they are. */
const choices = {
  language: ["en", "de"],
  scheme: ["system", "light", "dark"],
  keys: ["on", "off"],
} as const;

type Choices = {
  [Name in keyof typeof choices]: (typeof choices)[Name][number];
};
export type Language = Choices["language"];

export class Preferences {
  #chosen = $state<Partial<Choices>>({
    language: saved("language"),
    scheme: saved("scheme"),
    keys: saved("keys"),
  });

  /** The first language of the browser that Fedis speaks, unless chosen */
  get language(): Language {
    return (
      this.#chosen.language ??
      navigator.languages
        .map((tag) => known("language", tag.split("-")[0]))
        .find((language) => language !== undefined) ??
      "en"
    );
  }

  get scheme(): Choices["scheme"] {
    return this.#chosen.scheme ?? "system";
  }

  /** Whether single keys act as shortcuts */
  get keys(): boolean {
    return this.#chosen.keys !== "off";
  }

  choose<Name extends keyof Choices>(name: Name, value: Choices[Name]): void {
    this.#chosen[name] = value;
    try {
      localStorage.setItem(key(name), value);
    } catch {
      // A browser that stores nothing keeps the choice until the page is left.
    }
  }
}

const key = (name: string) => `fedis-${name}`;

function known<Name extends keyof Choices>(
  name: Name,
  value: string | null | undefined,
): Choices[Name] | undefined {
  const all: readonly string[] = choices[name];
  return all.includes(value ?? "") ? (value as Choices[Name]) : undefined;
}

function saved<Name extends keyof Choices>(
  name: Name,
): Choices[Name] | undefined {
  try {
    return known(name, localStorage.getItem(key(name)));
  } catch {
    return undefined;
  }
}

export const preferences = new Preferences();
