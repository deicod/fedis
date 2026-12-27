<script lang="ts" module>
  /** Outlines on a grid of 24 by 24 */
  const paths = {
    home: "M4 11l8-7 8 7v8a1 1 0 0 1-1 1h-4v-6H9v6H5a1 1 0 0 1-1-1z",
    search: "M10.5 17a6.5 6.5 0 1 0 0-13 6.5 6.5 0 0 0 0 13zM15.2 15.2L20 20",
    inbox:
      "M4 13l2.5-8h11L20 13v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1zM4 13h4.5a3.5 3.5 0 0 0 7 0H20",
    lists: "M4.5 6.5h.01M4.5 12h.01M4.5 17.5h.01M9 6.5h11M9 12h11M9 17.5h11",
    write: "M5 19l1-4L16.5 4.5a2.12 2.12 0 0 1 3 3L9 18zM14 7l3 3",
    you: "M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM4.5 20a7.5 7.5 0 0 1 15 0",
    key: "M8 15.5a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7zM11.5 12H20v3M16.5 12v2.5",
    moderation:
      "M12 3.5l7 2.5v5.5c0 4.2-2.8 7.4-7 9-4.2-1.6-7-4.8-7-9V6zM9 11.5l2.2 2.2L15 10",
    close: "M6 6l12 12M18 6L6 18",
    more: "M7 10l5 5 5-5",
    dots: "M5 12a1 1 0 1 0 2 0 1 1 0 0 0-2 0zM11 12a1 1 0 1 0 2 0 1 1 0 0 0-2 0zM17 12a1 1 0 1 0 2 0 1 1 0 0 0-2 0z",
    reply: "M9.5 6L4.5 11l5 5M4.5 11H14a5.5 5.5 0 0 1 5.5 5.5V18",
    quote:
      "M10 8H6a1 1 0 0 0-1 1v4a1 1 0 0 0 1 1h4zM10 8v6a4 4 0 0 1-4 4M19 8h-4a1 1 0 0 0-1 1v4a1 1 0 0 0 1 1h4zM19 8v6a4 4 0 0 1-4 4",
    like: "M12 20C7 16.5 4 13.4 4 9.8A4.3 4.3 0 0 1 12 7.6a4.3 4.3 0 0 1 8 2.2c0 3.6-3 6.7-8 10.2z",
    save: "M7 4.5h10a1 1 0 0 1 1 1V20l-6-4.5L6 20V5.5a1 1 0 0 1 1-1z",
    up: "M12 19V5M6 11l6-6 6 6",
    down: "M12 5v14M6 13l6 6 6-6",
    sound:
      "M9 17.5V6l10-2v11.5M9 17.5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0zM19 15.5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0z",
    check: "M5 12.5l4.5 4.5L19 7.5",
    boost:
      "M5 12V9.5a2 2 0 0 1 2-2h11M15 4.5l3 3-3 3M19 12v2.5a2 2 0 0 1-2 2H6M9 19.5l-3-3 3-3",
    public:
      "M12 20a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM4.5 12h15M12 4c2.3 2.2 3.5 4.9 3.5 8s-1.2 5.8-3.5 8c-2.3-2.2-3.5-4.9-3.5-8S9.7 6.2 12 4z",
    unlisted: "M19.5 14.5A8 8 0 0 1 9.5 4.5a8 8 0 1 0 10 10z",
    private:
      "M8 11V8a4 4 0 0 1 8 0v3M6.5 11h11a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1v-7a1 1 0 0 1 1-1z",
    direct:
      "M5 6h14a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1zM4.5 7l7.5 6 7.5-6",
  };
  export type IconName = keyof typeof paths;
</script>

<script lang="ts">
  /** A word or an accessible name always stands next to it. */
  let { name }: { name: IconName } = $props();
</script>

<svg viewBox="0 0 24 24" aria-hidden="true"><path d={paths[name]} /></svg>

<style>
  svg {
    flex: none;
    inline-size: var(--icon, 1.5rem);
    block-size: var(--icon, 1.5rem);
    fill: var(--icon-fill, none);
    stroke: currentColor;
    stroke-width: 1.75;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
