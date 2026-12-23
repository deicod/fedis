//! Campaign and share parameters used by Darqoma's StripTrackingParamsPolicy.
//! Short names like `si`, `ref` and `t` can be functional on other sites.

pub(super) fn global(name: &str) -> bool {
    matches!(
        name,
        "gclid"
            | "gclsrc"
            | "dclid"
            | "gbraid"
            | "wbraid"
            | "gad_source"
            | "gad_campaignid"
            | "srsltid"
            | "_ga"
            | "_gl"
            | "utm"
            | "fbclid"
            | "mibextid"
            | "sfnsn"
            | "fb_action_ids"
            | "fb_action_types"
            | "fb_ref"
            | "fb_source"
            | "action_object_map"
            | "action_type_map"
            | "action_ref_map"
            | "igshid"
            | "igsh"
            | "msclkid"
            | "twclid"
            | "ttclid"
            | "li_fat_id"
            | "epik"
            | "sccid"
            | "rdt_cid"
            | "yclid"
            | "ysclid"
            | "_openstat"
            | "irclickid"
            | "irgwc"
            | "obclid"
            | "dicbo"
            | "tblci"
            | "wickedid"
            | "rb_clickid"
            | "mc_cid"
            | "mc_eid"
            | "mc_tc"
            | "_hsenc"
            | "_hsmi"
            | "__hstc"
            | "__hssc"
            | "__hsfp"
            | "hsctatracking"
            | "mkt_tok"
            | "oly_anon_id"
            | "oly_enc_id"
            | "vero_id"
            | "vero_conv"
            | "__s"
            | "_kx"
            | "ml_subscriber"
            | "ml_subscriber_hash"
            | "ck_subscriber_id"
            | "s_cid"
            | "s_kwcid"
            | "ef_id"
            | "pk_campaign"
            | "pk_kwd"
            | "pk_keyword"
            | "pk_source"
            | "pk_medium"
            | "pk_content"
            | "pk_cid"
            | "xtor"
            | "wt_mc"
            | "wt_zmc"
            | "wtmc"
            | "wtrid"
            | "ns_campaign"
            | "ns_mchannel"
            | "ns_source"
            | "ns_linkname"
            | "ns_fee"
            | "cmpid"
            | "echobox"
            | "spm"
    ) || [
        "utm_", "at_", "mtm_", "piwik_", "matomo_", "hsa_", "ga_", "itm_", "hmb_", "bsft_",
        "_branch_", "wt.",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

pub(super) struct Rule {
    domains: &'static [&'static str],
    names: &'static [&'static str],
    prefixes: &'static [&'static str],
}

impl Rule {
    pub(super) fn for_host(host: &str) -> Option<&'static Self> {
        let host = host.trim_end_matches('.');
        SITES.iter().find(|rule| {
            rule.domains
                .iter()
                .any(|domain| matches_domain(host, domain))
        })
    }

    pub(super) fn tracks(&self, name: &str) -> bool {
        self.names.contains(&name) || self.prefixes.iter().any(|prefix| name.starts_with(prefix))
    }
}

fn matches_domain(host: &str, domain: &str) -> bool {
    if let Some(brand) = domain.strip_suffix(".*") {
        // Match amazon.de and amazon.co.uk, but not amazon.example.org.
        let mut labels = host.rsplit('.');
        let tld = labels.next().unwrap();
        let second = labels.next();
        return second == Some(brand)
            || (tld.len() == 2
                && matches!(second, Some("co" | "com"))
                && labels.next() == Some(brand));
    }
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|rest| rest.ends_with('.'))
}

const SITES: &[Rule] = &[
    Rule {
        domains: &["youtube.com", "youtu.be", "youtube-nocookie.com"],
        names: &[
            "si",
            "feature",
            "pp",
            "embeds_referring_euri",
            "embeds_referring_origin",
            "source_ve_path",
        ],
        prefixes: &[],
    },
    Rule {
        domains: &["spotify.com"],
        names: &["si", "nd", "dlsi"],
        prefixes: &[],
    },
    Rule {
        domains: &["twitter.com", "x.com"],
        names: &["s", "t", "ref_src", "ref_url"],
        prefixes: &[],
    },
    Rule {
        domains: &["facebook.com", "fb.com", "fb.watch"],
        names: &[
            "__tn__",
            "fref",
            "hc_ref",
            "ref",
            "refsrc",
            "rdid",
            "eav",
            "paipv",
            "comment_tracking",
            "notif_id",
            "notif_t",
        ],
        prefixes: &["__cft__", "__xts__"],
    },
    Rule {
        domains: &["threads.net", "threads.com"],
        names: &["xmt", "slof"],
        prefixes: &[],
    },
    Rule {
        domains: &["tiktok.com"],
        names: &[
            "_d",
            "_r",
            "_t",
            "checksum",
            "enter_from",
            "is_copy_url",
            "is_from_webapp",
            "sec_user_id",
            "sender_device",
            "sender_web_id",
            "share_app_id",
            "share_author_id",
            "share_item_id",
            "share_link_id",
            "social_sharing",
            "timestamp",
            "tt_from",
            "u_code",
            "user_id",
            "web_id",
        ],
        prefixes: &[],
    },
    Rule {
        domains: &["reddit.com", "redd.it"],
        names: &[
            "share_id",
            "rdt",
            "ref",
            "ref_source",
            "ref_campaign",
            "correlation_id",
        ],
        prefixes: &[],
    },
    Rule {
        domains: &["linkedin.com", "lnkd.in"],
        names: &[
            "trk",
            "trkinfo",
            "trkemail",
            "trackingid",
            "refid",
            "lipi",
            "lici",
            "midtoken",
            "midsig",
            "eid",
            "rcm",
        ],
        prefixes: &[],
    },
    Rule {
        domains: &["amazon.*"],
        names: &[
            "ref",
            "ref_",
            "_encoding",
            "ascsubtag",
            "camp",
            "content-id",
            "creative",
            "creativeasin",
            "crid",
            "dchild",
            "dib",
            "dib_tag",
            "linkcode",
            "linkid",
            "qid",
            "qualifier",
            "refrid",
            "skiptwisterog",
            "social_share",
            "spia",
            "sprefix",
            "sr",
            "starsleft",
        ],
        prefixes: &["pf_rd_", "pd_rd_"],
    },
    Rule {
        domains: &["imdb.com"],
        names: &["ref_"],
        prefixes: &["pf_rd_", "pd_rd_"],
    },
    Rule {
        domains: &["google.*"],
        names: &[
            "ved", "ei", "sxsrf", "sca_esv", "sca_upv", "gs_lcp", "gs_lp", "gs_ssp", "gs_l", "oq",
            "aqs", "uact", "rlz", "sourceid", "sclient", "bih", "biw", "dpr", "iflsig",
        ],
        prefixes: &[],
    },
    Rule {
        domains: &["bing.com"],
        names: &["form", "cvid", "pq", "qs", "sc", "sk", "sp"],
        prefixes: &[],
    },
    Rule {
        domains: &["msn.com"],
        names: &["ocid", "cvid", "pc", "ei"],
        prefixes: &[],
    },
    Rule {
        domains: &["yahoo.com"],
        names: &[
            "guccounter",
            "guce_referrer",
            "guce_referrer_sig",
            "soc_src",
            "soc_trk",
            "ncid",
            "tsrc",
            ".tsrc",
            "sr_share",
        ],
        prefixes: &[],
    },
    Rule {
        domains: &["ebay.*"],
        names: &[
            "_trkparms",
            "_trksid",
            "amdata",
            "campid",
            "customid",
            "mkcid",
            "mkevt",
            "mkrid",
            "toolid",
        ],
        prefixes: &[],
    },
    Rule {
        domains: &["aliexpress.*"],
        names: &[
            "aff_fcid",
            "aff_fsk",
            "aff_platform",
            "aff_trace_key",
            "afsmartredirect",
            "algo_expid",
            "algo_pvid",
            "btsid",
            "gatewayadapt",
            "pdp_ext_f",
            "pdp_npi",
            "pvid",
            "scm",
            "scm_id",
            "scm-url",
            "sk",
            "srcsns",
            "terminal_id",
            "ws_ab_test",
        ],
        prefixes: &[],
    },
    Rule {
        domains: &["etsy.com"],
        names: &[
            "click_key",
            "click_sum",
            "organic_search_click",
            "plkey",
            "rec_type",
            "ref",
        ],
        prefixes: &[],
    },
    Rule {
        domains: &["nytimes.com"],
        names: &[
            "smid",
            "smtyp",
            "partner",
            "emc",
            "nl",
            "campaign_id",
            "instance_id",
            "segment_id",
            "user_id",
            "regi_id",
            "te",
        ],
        prefixes: &[],
    },
    Rule {
        domains: &["washingtonpost.com"],
        names: &["itid", "wpisrc", "wpmk", "pwapi_token"],
        prefixes: &[],
    },
    Rule {
        domains: &["bloomberg.com"],
        names: &["srnd", "sref", "leadsource"],
        prefixes: &[],
    },
    Rule {
        domains: &["forbes.com"],
        names: &["sh", "ss"],
        prefixes: &[],
    },
    Rule {
        domains: &["theguardian.com"],
        names: &["cmp"],
        prefixes: &[],
    },
    Rule {
        domains: &["medium.com"],
        names: &["source"],
        prefixes: &[],
    },
    Rule {
        domains: &["substack.com"],
        names: &["r", "triedredirect"],
        prefixes: &[],
    },
    Rule {
        domains: &["apple.com"],
        names: &["itscg", "itsct", "uo"],
        prefixes: &[],
    },
    Rule {
        domains: &["twitch.tv"],
        names: &["tt_content", "tt_medium"],
        prefixes: &[],
    },
    Rule {
        domains: &["spiegel.de", "manager-magazin.de"],
        names: &[],
        prefixes: &["sara_"],
    },
    Rule {
        domains: &["faz.net"],
        names: &["gepc"],
        prefixes: &[],
    },
    Rule {
        domains: &["welt.de"],
        names: &["cid"],
        prefixes: &[],
    },
];
