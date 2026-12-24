/**
 * Keeps an answer from replacing that of a later request. Call the result once
 * per request, and what that returns on arrival. It is false for an old answer.
 */
export function latest(): () => () => boolean {
  let asked = 0;
  let answered = 0;
  return () => {
    const mine = ++asked;
    return () => {
      if (mine < answered) return false;
      answered = mine;
      return true;
    };
  };
}
