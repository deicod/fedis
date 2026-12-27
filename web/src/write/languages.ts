/** ISO 639-1 and what Mastodon v5.0.4 adds to it, as far as browsers know them */
const CODES =
  "aa ab ae af ak am an ar as av ay az ba be bg bi bm bn bo br bs ca ce ch co cr cs cu cv cy da de dv dz ee el en eo es et eu fa ff fi fj fo fr fy ga gd gl gn gu gv ha he hi ho hr ht hu hy hz ia id ie ig ii ik io is it iu ja jv ka kg ki kj kk kl km kn ko kr ks ku kv kw ky la lb lg li ln lo lt lu lv mg mh mi mk ml mn mr ms mt my na nb nd ne ng nl nn nr nv ny oc oj om or os pa pi pl ps pt qu rm rn ro ru rw sa sc sd se sg si sk sl sm sn so sq sr ss st su sv sw ta te tg th ti tk tl tn to tr ts tt tw ty ug uk ur uz ve vi vo wa wo xh yi yo za zh zu ast chr ckb csb gsw jbo kab lfn moh nds sco sma smj szl tok xal zgh".split(
    " ",
  );

export interface Choice {
  tag: string;
  name: string;
}

/** The language somebody probably writes in, as long as nobody has said so */
export const spoken = (): string => base(navigator.language) ?? "en";

/**
 * All languages by their names in the language of the interface. Those that the
 * reader uses come first.
 */
export function languages(
  shown: string,
  known: string[],
): { yours: Choice[]; others: Choice[] } {
  const name = naming(shown);
  const choice = (tag: string): Choice => ({ tag, name: name(tag) ?? tag });
  const own = navigator.languages.flatMap((tag) => base(tag) ?? []);
  const yours = [...new Set([...known, ...own])].map(choice);
  // Some codes share a name, such as those of Akan and Twi.
  const named = new Set(yours.map(({ name }) => name));
  const others = CODES.filter(name)
    .map(choice)
    .filter(({ name }) => !named.has(name) && named.add(name))
    .sort((a, b) => a.name.localeCompare(b.name, shown));
  return { yours, others };
}

/** Names languages in another one, as far as the browser knows them */
export function naming(shown: string): (tag: string) => string | undefined {
  const names = new Intl.DisplayNames(shown, {
    type: "language",
    fallback: "none",
  });
  return (tag) => {
    try {
      return names.of(tag);
    } catch {
      // Fedis accepts more tags than a browser, such as zh-cmn.
      return undefined;
    }
  };
}

function base(tag: string): string | undefined {
  try {
    return new Intl.Locale(tag).language;
  } catch {
    return undefined;
  }
}
