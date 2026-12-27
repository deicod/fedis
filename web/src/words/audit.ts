import type { Event } from "../api/audit.ts";
import { catalog } from "./catalog.ts";

const id = (value: string | null) => (value ? ` #${value}` : "");

type Entry = [label: string, predicate: string | ((event: Event) => string)];

export const audit = catalog({
  en: {
    recorded: "Fedis records which events you read on this page.",
    subject: "Audit subject login ID",
    actor: "Staff login ID",
    action: "Action",
    any: "All actions",
    from: "From date (UTC)",
    before: "Before date (UTC)",
    dates: "The end date must be after the start date.",
    search: "Filter log",
    empty: "There are no matching events.",
    pages: "Log pages",
    older: "Older events",
    newer: "Newer events",
    latest: "Latest events",
    case: (value: string) => `Case #${value}`,
    profile: (value: string) => `Profile #${value}`,
    login: (value: string) => `Login #${value}`,
    operator: "An operator",
    unknown: "recorded a staff event",
    actions: {
      set_staff: [
        "Staff appointment",
        (e) => `appointed login #${e.target_user_id} as staff`,
      ],
      remove_staff: [
        "Staff removal",
        (e) => `ended the staff appointment for login #${e.target_user_id}`,
      ],
      read_audit: [
        "Audit event inspection",
        (e) => `inspected audit event${id(e.item_id)}`,
      ],
      list_audit: ["Log page inspection", "read a page of the audit log"],
      list_reports: ["Case list inspection", "read a list of cases"],
      read_report: ["Case inspection", "read the case"],
      read_evidence: [
        "Evidence inspection",
        (e) => `inspected the evidence for post${id(e.item_id)}`,
      ],
      assign_to_self: ["Case assignment", "assigned the case to themselves"],
      unassign: ["Case release", "released the case"],
      resolve: ["Case closure", "closed the case"],
      reopen: ["Case reopening", "reopened the case"],
      update_report: ["Case correction", "corrected the case"],
      list_accounts: ["Profile list inspection", "read a list of profiles"],
      read_account: ["Profile inspection", "read the profile"],
      account_action: [
        "Profile decision",
        (e) => {
          const choices: Record<string, string> = {
            none: "warned the profile",
            sensitive: "covered media from the profile",
            silence: "limited the profile",
            suspend: "suspended the profile",
            disable: "froze the login",
          };
          const action =
            choices[e.detail ?? ""] ?? "made a decision about the profile";
          return e.item_id ? `${action} (decision #${e.item_id})` : action;
        },
      ],
      post_action: [
        "Post decision",
        (e) => {
          const choices: Record<string, string> = {
            delete: "removed",
            mark_as_sensitive: "covered media in",
          };
          const action = choices[e.detail ?? ""];
          return action
            ? `${action} post${id(e.item_id)}`
            : `made a decision about post${id(e.item_id)}`;
        },
      ],
      reverse_action: [
        "Decision lifted",
        (e) => {
          if (e.detail === "delete") return `restored post${id(e.item_id)}`;
          if (e.detail === "mark_as_sensitive")
            return `uncovered media in post${id(e.item_id)}`;
          return `lifted decision${id(e.item_id)}`;
        },
      ],
      list_appeals: ["Appeal list inspection", "read a list of appeals"],
      read_appeal: ["Appeal inspection", (e) => `read appeal${id(e.item_id)}`],
      approve: ["Appeal approval", (e) => `approved appeal${id(e.item_id)}`],
      reject: ["Appeal rejection", (e) => `rejected appeal${id(e.item_id)}`],
      manage_domain: [
        "Server rule change",
        (e) => `${change(e)} server rule${id(e.item_id)}`,
      ],
      manage_instance: [
        "Instance settings change",
        "changed the instance settings",
      ],
      manage_rule: [
        "Instance rule change",
        (e) =>
          `${e.detail === "remove" ? "retired" : change(e)} instance rule${id(e.item_id)}`,
      ],
      list_domains: [
        "Server rule list inspection",
        "read a list of server rules",
      ],
      read_domain: [
        "Server rule inspection",
        (e) => `read server rule${id(e.item_id)}`,
      ],
      preview_domain: [
        "Server rule preview",
        "checked which rules apply to a server",
      ],
      list_email_domain_blocks: [
        "Email domain block list inspection",
        "read a list of email domain blocks",
      ],
      read_email_domain_block: [
        "Email domain block inspection",
        (e) => `read email domain block${id(e.item_id)}`,
      ],
      manage_email_domain_block: [
        "Email domain block change",
        (e) => `${change(e)} email domain block${id(e.item_id)}`,
      ],
      staff_alerts: ["Staff alerts", "accessed staff alerts"],
    } satisfies Record<string, Entry>,
  },
  de: {
    recorded: "Fedis hält fest, welche Ereignisse du auf dieser Seite liest.",
    subject: "Anmelde-ID des Protokollsubjekts",
    actor: "Anmelde-ID des Teammitglieds",
    action: "Aktion",
    any: "Alle Aktionen",
    from: "Ab Datum (UTC)",
    before: "Vor Datum (UTC)",
    dates: "Das Enddatum muss nach dem Startdatum liegen.",
    search: "Protokoll filtern",
    empty: "Es gibt keine passenden Ereignisse.",
    pages: "Protokollseiten",
    older: "Ältere Ereignisse",
    newer: "Neuere Ereignisse",
    latest: "Neueste Ereignisse",
    case: (value) => `Fall #${value}`,
    profile: (value) => `Profil #${value}`,
    login: (value) => `Anmeldung #${value}`,
    operator: "Die Serververwaltung",
    unknown: "hat eine Aktion der Moderation protokolliert",
    actions: {
      set_staff: [
        "Ernennung",
        (e) =>
          `hat Anmeldung #${e.target_user_id} in das Moderationsteam aufgenommen`,
      ],
      remove_staff: [
        "Abberufung",
        (e) =>
          `hat Anmeldung #${e.target_user_id} aus dem Moderationsteam entfernt`,
      ],
      read_audit: [
        "Ereignis gelesen",
        (e) => `hat das Protokollereignis${id(e.item_id)} gelesen`,
      ],
      list_audit: [
        "Protokollseite gelesen",
        "hat eine Seite im Protokoll gelesen",
      ],
      list_reports: ["Fallliste gelesen", "hat eine Liste von Fällen gelesen"],
      read_report: ["Fall gelesen", "hat den Fall gelesen"],
      read_evidence: [
        "Belege gelesen",
        (e) => `hat die Belege zum Beitrag${id(e.item_id)} eingesehen`,
      ],
      assign_to_self: ["Fall übernommen", "hat den Fall selbst übernommen"],
      unassign: ["Fall abgegeben", "hat den Fall abgegeben"],
      resolve: ["Fall geschlossen", "hat den Fall geschlossen"],
      reopen: ["Fall erneut geöffnet", "hat den Fall erneut geöffnet"],
      update_report: ["Fall berichtigt", "hat den Fall berichtigt"],
      list_accounts: [
        "Profilliste gelesen",
        "hat eine Liste von Profilen gelesen",
      ],
      read_account: ["Profil gelesen", "hat das Profil gelesen"],
      account_action: [
        "Entscheidung zum Profil",
        (e) => {
          const choices: Record<string, string> = {
            none: "das Profil verwarnt",
            sensitive: "Medien des Profils verdeckt",
            silence: "das Profil eingeschränkt",
            suspend: "das Profil gesperrt",
            disable: "die Anmeldung eingefroren",
          };
          const action =
            choices[e.detail ?? ""] ??
            "eine Entscheidung über das Profil getroffen";
          return e.item_id
            ? `hat ${action} (Entscheidung #${e.item_id})`
            : `hat ${action}`;
        },
      ],
      post_action: [
        "Entscheidung zum Beitrag",
        (e) => {
          if (e.detail === "delete")
            return `hat den Beitrag${id(e.item_id)} entfernt`;
          if (e.detail === "mark_as_sensitive")
            return `hat Medien im Beitrag${id(e.item_id)} verdeckt`;
          return `hat eine Entscheidung zum Beitrag${id(e.item_id)} getroffen`;
        },
      ],
      reverse_action: [
        "Entscheidung aufgehoben",
        (e) => {
          if (e.detail === "delete")
            return `hat den Beitrag${id(e.item_id)} wiederhergestellt`;
          if (e.detail === "mark_as_sensitive")
            return `hat Medien im Beitrag${id(e.item_id)} wieder freigegeben`;
          return `hat die Entscheidung${id(e.item_id)} aufgehoben`;
        },
      ],
      list_appeals: [
        "Einspruchsliste gelesen",
        "hat eine Liste von Einsprüchen gelesen",
      ],
      read_appeal: [
        "Einspruch gelesen",
        (e) => `hat den Einspruch${id(e.item_id)} gelesen`,
      ],
      approve: [
        "Einspruch angenommen",
        (e) => `hat den Einspruch${id(e.item_id)} angenommen`,
      ],
      reject: [
        "Einspruch abgelehnt",
        (e) => `hat den Einspruch${id(e.item_id)} abgelehnt`,
      ],
      manage_domain: [
        "Serverregel geändert",
        (e) => `hat Serverregel${id(e.item_id)} ${aenderung(e)}`,
      ],
      manage_instance: [
        "Instanzeinstellungen geändert",
        "hat die Einstellungen der Instanz geändert",
      ],
      manage_rule: [
        "Instanzregel geändert",
        (e) =>
          `hat Instanzregel${id(e.item_id)} ${e.detail === "remove" ? "außer Kraft gesetzt" : aenderung(e)}`,
      ],
      list_domains: [
        "Serverregelliste gelesen",
        "hat eine Liste von Serverregeln gelesen",
      ],
      read_domain: [
        "Serverregel gelesen",
        (e) => `hat Serverregel${id(e.item_id)} gelesen`,
      ],
      preview_domain: [
        "Serverregeln geprüft",
        "hat die geltenden Regeln für einen Server geprüft",
      ],
      list_email_domain_blocks: [
        "Liste der E-Mail-Domainsperren gelesen",
        "hat eine Liste von E-Mail-Domainsperren gelesen",
      ],
      read_email_domain_block: [
        "E-Mail-Domainsperre gelesen",
        (e) => `hat E-Mail-Domainsperre${id(e.item_id)} gelesen`,
      ],
      manage_email_domain_block: [
        "E-Mail-Domainsperre geändert",
        (e) => `hat E-Mail-Domainsperre${id(e.item_id)} ${aenderung(e)}`,
      ],
      staff_alerts: [
        "Hinweise für das Team",
        "hat Hinweise für das Team aufgerufen",
      ],
    } satisfies Record<string, Entry>,
  },
});

function change(event: Event): string {
  return event.detail === "add"
    ? "added"
    : event.detail === "remove"
      ? "removed"
      : "changed";
}

function aenderung(event: Event): string {
  return event.detail === "add"
    ? "hinzugefügt"
    : event.detail === "remove"
      ? "entfernt"
      : "geändert";
}

export function sentence(
  event: Event,
  words: ReturnType<typeof audit>,
): string {
  const actions: Record<string, Entry> = words.actions;
  const predicate = Object.hasOwn(actions, event.action)
    ? actions[event.action]?.[1]
    : undefined;
  const actor = event.actor_user_id
    ? words.login(event.actor_user_id)
    : words.operator;
  return `${actor} ${typeof predicate === "function" ? predicate(event) : (predicate ?? words.unknown)}.`;
}
