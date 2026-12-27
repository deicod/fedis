# Web design

## Decision

Fedis [refuses to guess an audience](posts.md#publishing-in-m4). The
interface makes that rule visible. Public writing sits open on the page.
Everything with a limited audience sits in a closed frame. That is the one
bold idea. The rest stays quiet, with a single typeface, a few colors
that each have one meaning and no numbers that ask for attention.

These rules apply to every page of the [web client](web-client.md),
including the [staff workspace](staff-workspace.md).

## The audience is the frame

| Audience | API value | In a list | Publish button |
| --- | --- | --- | --- |
| Public | `public` | Open row, audience named | Post publicly |
| Quiet public | `unlisted` | Open row, audience named | Post quietly |
| Followers | `private` | Closed frame, audience named | Post to followers |
| Private mention | `direct` | Closed frame with the names of all recipients | Send to Carol |

The API also returns `private` for [limited posts](posts.md#who-can-read-a-post).
Call the audience "Followers" on your own posts and "Limited" on posts by
others. Always add words and an icon. A frame or a color alone never
carries the meaning.

### The composer

Writing works like a letter. The first line names the sender and the
recipients. The button repeats where the post goes. Members of several
profiles then notice the wrong sender before they publish.

```text
 Public, open                            Followers, closed
 ────────────────────────────────────    ┌──────────────────────────────────┐
 From @alex      To everyone       ▾     │ From @project   To followers   ▾ │
                                         │                                  │
 Rain by noon. Take the early train.     │ Moving on Friday. Boxes welcome. │
                                         │                                  │
 Image  Poll  Warning  English           │ Image  Poll  Warning  English    │
                 [ Post publicly ]       │             [ Post to followers ]│
 ────────────────────────────────────    └──────────────────────────────────┘
```

- Start with the audience you [saved for this profile](authentication.md#authorized-identity).
  A reply starts no wider than the post it answers. The menu explains each
  choice in one sentence.
- A reply shows the post it answers above the letter. It begins with the names of
  its author and everybody named there. If more people can read the reply than that
  post, the first line says so for as long as it is true.
- A quote shows the quoted post below the text, as in the finished post. It starts no
  wider than that post. If its author decides first, say so before publishing and offer
  only audiences that the author can read.
- A private mention lists its recipients as removable names. A name in
  the text alone [grants no access](posts.md#who-can-read-a-post). Offer
  to add that person as a recipient. A post for followers lists the people who
  can read it without following you.
- Suggestions for a name or a hashtag open below the text. The arrow keys choose
  one, and Enter or Tab takes it. Nothing is chosen at first, so Enter still
  begins a new line.
- Widening the audience of a draft redraws the frame and says who can now
  read it. Offer only audiences the member may use.
- Show the remaining characters once fewer than 500 are left. A screen reader
  hears of it at 500, 100 and 20 and when the text is too long.
- If the post you answer or quote is gone, say so and offer to post without it.
- If the saved audience is not on offer, choose none. The button then says "Post"
  and asks for one. An editor of a profile that writes to followers sees this.
- Files stand between the text and the options, one below the other. Each has a small
  picture, a field for its description and buttons to move or remove it. The field says
  whom the description is for, but nobody has to fill it in.
- A poll takes the place of the files, with one field per answer and another empty one below.
  Say "Open for 3 days" and never ask for a date. The button that is out of reach
  stays in place, next to the reason.
- Say in one sentence why a file stays out, and name the file. If another attempt can
  help, offer it beside the file. A post waits until all of its files are ready.
- The options stand below the text. A post for followers has no choice about
  quotes, because nobody else can quote it.
- The new post opens in place of the composer. `Ctrl+Enter` publishes as well.
- An edit opens the same letter with the button "Save changes". Its readers stand there as
  words without a menu. Say so if the post has changed since or if saving deletes votes.
  "Cancel" and "Save changes" both lead back to where the edit began.

## Layout

```text
 Wide                                                     Phone
┌──────────┬─────────────────────┬──────────────────┐   ┌─────────────────┐
│ Home     │ Carol               │ Conversation     │   │ Carol           │
│ Search   │ Rain by noon.       │                  │   │ Rain by noon.   │
│ Inbox    │                     │ Carol            │   │                 │
│ Lists    │┌───────────────────┐│ Rain by noon.    │   │┌───────────────┐│
│          ││ Dave      Limited ││                  │   ││ Dave  Limited ││
│ Write    ││ Moving on Friday. ││   Eve            │   ││ Moving on …   ││
│          │└───────────────────┘│   Take the train │   │└───────────────┘│
│          │                     │                  │   ├─────────────────┤
│ @project │ Eve                 │                  │   │ Home   Search   │
│          │ Found your umbrella │                  │   │ Write  Inbox You│
└──────────┴─────────────────────┴──────────────────┘   └─────────────────┘
```

- **Phone.** One column and a bottom bar with five entries, each with an
  icon and a word.
- **From 48rem.** The entries move to a rail on the left. The reading
  column stays at most 38rem wide.
- **From 72rem.** A conversation or profile opens in a second pane while
  the list keeps its place. Leave the pane empty until something is selected.

Lists have no entry in the bottom bar. There they are in the menu behind
"You", next to the profile, the settings and the keyboard shortcuts. Every menu
opens where there is more room and scrolls if that is too little, as on a phone
held sideways. The menu
leads to saved and liked posts and to the page about this server on every screen.
"Moderation" is in the rail and, on a phone, in the same menu. It appears only for a profile that is appointed as staff.
Visitors see only "Home", "Search", "Sign in" and "You". "Sign in" is absent where the page
itself is the sign-in.

The last entry names the acting profile on every page. The bar shortens a
long handle, the menu behind it shows all of it. People with several profiles
switch there, and everybody signs out there.

Align everything to the left. Separate open rows with space and a thin
rule. Keep shadows for menus, dialogs and notices that float above the page.
The acting profile stays in view on every page.

## A post

Order the parts as people read them. First who boosted it, then author
and handle, time and audience, then text, media, quote and actions.

- Show the full handle including the server for remote people.
- Use relative times for one day, then dates. The time links to the
  conversation.
- A warning replaces the text until it is opened. Its button reads
  "Show post". Cover sensitive media and keep the description available.
  Whoever opens a warning sees the media as well.
- An image opens in a window of its own, first fitted and then pixel by pixel.
  Animations stand still until then. Sound loads when somebody plays it.
- A line at the side marks a quoted post, because a frame would say that its
  audience is limited. Say why a quote is missing. If you muted its author, say so and
  offer "Show post".
- "Quote" stands next to "Reply" where the author allows it. Elsewhere it is absent.
- A request to quote your post shows that post with "Allow quote" and "Refuse quote"
  wherever the quoting post appears. "Withdraw quote" stands only in the opened
  conversation. A refusal and a withdrawal are final, so ask first.
- A poll names the share of each answer as a number next to its bar, and your own with "Your vote".
  Before you vote it says that you can't change it later. Authors only see the result.
- Preview a link with its image, title and server, but only in posts without
  media or a quote.
- Offer Reply, Boost, Like, Save and one menu for everything else, but only to
  members. A post that is part of another or of a reply has no actions. Explain
  why an action is unavailable instead of letting it fail.
- On a phone the actions are icons in one line. With more space each has its word. A
  reaction that counts has a line below it and a filled icon.
- Tell after a boost who sees it and offer "Undo" there as well. A post that not everyone can
  read keeps a pale "Boost", which says why when it is pressed.
- "Edited" stands next to the audience and opens the earlier versions. In a post that is
  part of another it is only a word.
- "More" stands behind the other actions and only if it has something to offer. For an own
  post that is "Edit post" and "Delete post", for others what you can do about the author.
  "Follow @dave", "Mute @dave" and "Block @dave" say who that is, because a boost shows two people.
- New posts wait behind a button next to the title of a list. It stays in view,
  covers no title and takes no space.
- Counts appear only in the opened conversation. A list says only whether
  there are replies.
- Tell authors when their own image lacks a description. Do not
  comment on the images of others.

## A conversation

The posts before the chosen one stand above it in one line, the replies below.
The chosen post alone shows its exact time, its counts and when it was edited.
Leave out a count of zero. A thicker rule ends the post.

- Each reply stands further to the side than the post it answers, up to three
  levels. Below that, a line above the reply names whom it answers.
- Name what the page leaves out. "Show earlier posts" stands above the first
  post and "More replies to @eve" below a branch that continues. If the chosen
  post itself has more replies, say so and link to it on its own server.
- Earlier versions open in a window of their own, the last one first. Whoever
  reads the post may read them.

## A profile

Begin with the images, the name and the full handle, then the relationship in
words, whatever limits the profile, the bio, the fields and the counts. Nobody
has to know what an icon or a badge means.

- Say "You follow each other", "Follows you" or "You asked to follow". Say nothing
  if there is no relationship.
- Say that somebody approves each follower and that moderators limited a
  profile. A blocked, suspended or unknown one gets a single text, whatever the
  reason, and a search for its handle.
- Link a remote person to the profile on their own server. If that server did not
  send the counts, say so and never show a zero.
- The three parts are "Posts", "With replies" and "Media". A thread that somebody
  continues alone stays in "Posts". Below the last post of a remote person stands
  that Fedis knows only some of them.
- An image that does not load leaves a quiet area of the same size.
- Below the relationship stands one button, such as "Follow" or "Unfollow", next to "More". An open
  request adds "Approve" and "Reject", a mute "Unmute".
- Say until when somebody is muted and that you get an alert about each new post.
- The numbers of your own profile lead to the lists of these people.
- "More" leads to the [lists](#lists) of somebody you follow.

### The editor

- Show the public profile next to the fields, below them on a phone. It changes with every key and leads nowhere.
- Say below the title of each section whom it concerns. A button names what it saves and rests until something has changed.
- One empty field follows the filled ones. Whoever empties a field removes it.
- An image opens with the part that others will see. A finger drags it, and three controls do the same by keyboard.
- The page takes both columns until a profile or a post opens beside it.

### Sign-in and access

- The page answers three questions in this order: how you sign in, where you are signed in and which apps have access.
- Say above the methods if only one is left or if there are no recovery codes, with the consequence and next to a thin
  resin line. Both notes disappear as soon as that has changed.
- Every row names one thing with its date and ends with the buttons for it. A row without a button is this browser.
- A button that cannot work stays in its place and the text below says what is missing.
- Ask before anything is removed or ended, and name what goes with it. There is no undo for these steps.

### Recovering access

- "I can't sign in any more" stands below every sign-in form. The pages of the server show it only if Fedis offers the client.
- One step at a time, each with one main button. The text above it says what the step uses up and what it leaves alone.
- The last step lists everything that ends next to a thin resin line. Its button repeats that.
- The title stays the same through all steps. The focus goes to the first empty field or to the text.

### Decisions and appeals

- After a failed sign-in, offer the same link for every kind of failure.
- Give email and code their own steps. Once the code works, focus the list.
- Name each decision, its reason and rules, its effect and its deadline. Use the same place for the appeal's outcome.
- Before sending, explain that the appeal counts for every owner and its text is private to the author.

### The team

- Describe a role and an exception by what the person can do, never by the name of a permission. Every line completes "can".
- Compare before and after ahead of each change, with the losses first. Lost and new abilities stand in separate lists. Access to
  earlier private mentions stands next to a thin resin line.
- A button names its step, such as "Make editor" or "Take away". "Change now" only follows the comparison.
- Members appear by the profile they were invited by. Without one they are "Member 2 without a known profile", numbered by the age of
  their membership.
- The rows of a member show role and exceptions. Everything else is in the dialog.

### The front door and the page about this server

- The front door begins with the name and the short description, then the sign-in. The rules and the contact follow below
  the two audiences, the recent posts come last.
- Number the rules, so that people can refer to one.
- Say on the page about this server what is missing, such as "This server has published no privacy policy." Never
  fill the gap with a text that nobody has decided on.

### The staff workspace

- The title is "Moderation", and the places stand below it like the parts of a page.
- A case in the queue shows whom it is about, the reason, the comment in two lines, its age and who has taken it. The whole
  row opens it. An appeal looks the same, with the decision and the message. The number next to "Queue" is the only one that counts something.
- The case page follows the order of the work. First its state with one button to take, release or reopen it, then the person, the
  comment, the reason, the reported posts, earlier decisions and at the end the choice. What it does stands above the button.
- The decisions are one group from the mildest to the hardest. The button repeats the chosen one, such as "Suspend and close case".
  A second group asks which posts or which login. If there is only one, it is chosen already.
- Earlier decisions show their date, who took them, when they were lifted and the private note. After the first five a button shows
  the rest, but those that still hold are always there.
- A post that not everyone can read is a frame with a number. Its button "Open and record" says what a look means.
- Above the settings stands who changed one last and when.
- The preview stands beside the fields, below them on a phone. It is the public page itself.
- Each rule has "Edit" and "Retire". "Retire" says that the rule doesn't come back, only as a new one.
- A button that Fedis would refuse, such as "Open sign-up" without mail delivery, stays in its place next to the reason.

### Pages of the server

[Sign-up](../src/signup.html), [enrollment](../src/enroll.html), the [sign-in for an app](../src/oauth_login.html) and the
question about an app come from the server and also work without the client. `/pages.css` begins with the client's
[tokens](../web/src/parts/tokens.css) and [basics](../web/src/parts/base.css), so colors and typeface cannot drift apart. The rules in
[`pages.css`](../src/pages.css) follow.

- The question about an app names the app, says in words what it can do and shows the exact scopes and the callback below. The
  words are those of the list of apps. It has no script.
- Phones also open these pages in older browsers. Without `light-dark()` they keep the browser's own fields and buttons.
- They are in English and follow the scheme of the system, because the choices of a member live in the client.

## Lists

A list is a page of its own for people you follow. Say in words what makes it differ from
home, above its first post: which replies it shows and whether its people are missing from
Home. Nobody learns that they are on a list, and the overview says so.

- The two parts are "Posts" and "People". "Change" and "Delete list" stand above both.
- The three rules are "To people on this list", "To anyone you follow" and "None". Never
  show the names of the API.
- An exclusive list is called "Not in Home". The question before its deletion says that these posts return there.

## The inbox

Each entry is a sentence, such as "Carol, Dave and 3 others liked your post". It names two
people at most and counts the others. An icon or the face of a single person stands before it.

- Whatever others have written stands below as a whole post with its actions. Of the own post
  the first two lines suffice, or its warning if it has one. They lead to the conversation.
- "Everything", "Mentions" and "Requests" are the only choice. There are no filters by type.
- People who wait for a decision stand above the entries on a sheet of their own, three at most. Say
  who wrote how often, show the latest text and offer "Accept" and "Dismiss".
- The rules for who has to wait are six sentences that end in a choice, such as "Entries from bots you
  don't follow / wait as a request". Say above them that what is dropped is gone for good.
- Say "New" in words next to what was unread. Never color a whole entry.
- Decisions stand in the entry itself, "Approve" and "Reject" for a follow request and those
  [for a quote](#a-post). An answered follow request goes, and a notice repeats the result.
- "Dismiss" stands at the end of each sentence. "Clear inbox" stands apart from the title,
  because the offer of new entries needs that space.

## Color and type

| Token | Light | Dark | Use |
| --- | --- | --- | --- |
| Page | `#f6faf8` | `#0f1b18` | Background |
| Sheet | `#ffffff` | `#182723` | Closed frames, menus and dialogs |
| Ink | `#14302a` | `#e8f2ee` | Text |
| Quiet | `#48625c` | `#a7bdb6` | Handles, times and hints |
| Edge | `#6d8780` | `#6f8c84` | Outlines of fields and closed frames |
| Rule | `#d3dfdb` | `#2a3d38` | Thin separators without meaning |
| Pine | `#18574c` | `#94ead3` | Links, main action and focus |
| Heather | `#67467c` | `#d2b6e6` | Limited audiences |
| Resin | `#7d4c00` | `#f0c078` | Pending and warnings |
| Clay | `#a2332a` | `#ffaea2` | Deletion and restrictions |

Every text color
reaches at least 6.2:1 on page and sheet in both schemes. Edge reaches
3.6:1. Follow the system's scheme unless the member chooses one.

Use [Atkinson Hyperlegible Next](https://github.com/googlefonts/atkinson-hyperlegible-next)
for all text. People recognize each other by handle and domain here. The
typeface keeps `I`, `l`, `1`, `O` and `0` apart, so a copy like
`@aIex` stands out next to `@alex`. Bundle the 34 KiB Latin file under its
[open license](https://openfontlicense.org/) and fall back to the system font for other scripts.

- **Icons.** One set of outline icons bundled with the client, always with
  a word or an accessible name.
- **Sizes.** 0.875rem for hints, 1.0625rem for text, 1.375rem for page
  titles and 1.75rem for the front door.
- **Lines.** 1.5 line height and at most 68 characters.
- **Space.** Multiples of 4 px. Round controls by 8 px and frames by 12 px.

## Motion

Motion answers an action and ends within 200 ms. A menu opens, a sent
post joins the list, a second pane slides in. Nothing moves on its own.
With reduced motion enabled, states change without a transition.

A notice does not disappear on its own either. It stays until somebody
closes it, another one takes its place or the page changes. Nobody has to
hurry to undo something.

## Words

Use the reference's words for shared concepts, such as post, boost, like,
follow, mute, block, "Quiet public" and "Private mention". Call the
notifications page "Inbox", because private mentions and requests arrive
there too. Write short sentences in sentence case. In German, address
people with "du".

A button says what happens and the confirmation repeats it. "Post to
followers" becomes "Posted to followers". Prefer undo to a question. Ask
first only before a deletion, a staff decision or a step that ends a follow for good,
and name the effect.

| Situation | Text |
| --- | --- |
| Missing team permission | Your role on @project doesn't allow this. Ask an owner. |
| Missing or hidden post | This post is gone or not visible to you. |
| Missing or hidden profile | This profile is gone or not visible to you. |
| File without an answer | This file is gone or can't be loaded. |
| Rate limit | That was a lot in one minute. Try again in 40 seconds. |
| Server unreachable | Fedis isn't answering. Your text is still here. |
| Request refused | Fedis didn't accept this. Check it and try again. |
| No room for a file | Fedis has no room left for this file. |
| Access renewed during a change | That didn't go through. Try again. |
| Signed out elsewhere | You're signed out. Sign in to continue. |
| Passkey cancelled or missing | No passkey was used. Try again or use a password. |
| Before a change to sign-in or access | Confirm that it's you. For the next five minutes you can then change how you sign in and who has access. |
| Login of somebody else beside the page | This login belongs to somebody else. Use your own to change something here. |
| Only one way to sign in | You have only one way to sign in. Add another one, so that you still get in if you lose it. |
| No recovery codes | You have no recovery codes. If you lose your passkeys and your password, nobody can let you in again. |
| Last way to sign in | This is your last way to sign in. Add another one first. |
| Before the only second step is removed | This is the only second step, so your password goes with it. |
| Password too short, too long or common | This password is too short, too long or too common. Choose another one. |
| Second step too late | This wasn't confirmed in time. Start again. Nothing has changed. |
| Second step refused after a lost answer | An answer got lost, so this may already work. Close this and check the list, or start again. |
| Recovery codes without an answer | Fedis hasn't confirmed new codes. Create them again, because the ones you have may no longer work. |
| Passkey cancelled, missing or already there | No passkey was created. Try again, or use another device if this one already has one for you. |
| Recovery asked for, whoever has the address | If this address belongs to somebody with recovery codes, an email is on its way. Only the newest one works, for 15 minutes. |
| Codes for a recovery refused | These codes don't work together. Only the newest email counts, for 15 minutes, and each recovery code works once. |
| Before the last step of a recovery | Your new passkey is ready. Once you use it, everything else ends: |
| Recovery too late | This recovery has ended. Request a new email and use another recovery code. |
| Last step of a recovery without an answer | An answer got lost, so your new passkey may already be the only way in. Try to sign in with it first. |
| Password refused, whatever the reason | This email address and password don't match. Check both. |
| Code refused | This code doesn't work. Each one works only once, so wait for the next. |
| Nobody has this name | Fedis can't find @dave. Check the name. |
| Post you answer is gone | The post you answer is gone or not visible to you. |
| Post without an answer | Fedis hasn't confirmed this post. Try again. It won't appear twice. |
| Another version found | Fedis has already published a version of this. Compare it before you post again. |
| Edit without an answer | Fedis hasn't confirmed your changes. Try again. |
| Post changed since it was opened | This post has changed since you opened it. If you save anyway, only what you changed here replaces the newer version. |
| Post you edit is gone | The post you edit is gone or not visible to you. Your text is still here. |
| Post boosted | Boosted. Your followers see it in Home and everyone on your profile. |
| Boost of a restricted post | Only a post that everyone can read can be boosted. |
| Follow request approved | @dave follows you now and can read your posts to followers. |
| Follow request rejected | Request rejected. @dave can ask again. |
| Following | You follow @dave now. New posts appear in Home. |
| Asked to follow | Request sent. You follow @dave as soon as it is approved. |
| Unfollowed | You no longer follow @dave. Their posts leave Home. |
| Before unfollowing somebody who approves followers | Their posts leave Home, and you lose access to their posts to followers. To follow again you have to ask @dave. |
| Before a mute | Their posts leave Home, lists and public pages, and you get no alerts about them. You still find them on their profile. Follows stay as they are, and nobody tells @dave. |
| Before a block | You no longer see each other's profiles and posts here. Follows end in both directions and don't return if you unblock @dave later. |
| Blocked | @dave is blocked. Undo ends the block, but follows don't return. |
| Before a follower is removed | They no longer see your new posts in Home or read your posts to followers. You can't undo this. @dave can follow you again. |
| Follow request withdrawn, replaced or answered | This request from @dave is no longer open. A new one appears as a new entry. |
| Before the inbox is cleared | All entries go for good, also those you haven't seen yet and those that wait as a request. Posts and follow requests stay. Nothing changes for others who act for @project. |
| Request accepted | Accepted. Entries from @dave now go to the inbox, also those that have waited. |
| Request dismissed | Dismissed. If @dave writes to you again, that makes a new request. |
| Request with something the role hides | Your role doesn't let you read everything in this request. Ask an owner to decide. |
| Rule about notifications changed | Saved. This counts from now on. |
| Before a deletion | It will be gone here for good, together with its boosts, likes and votes. Copies on other servers can remain. |
| Colleague changed the same part of the profile | Someone else has changed the name since you opened this page. If you save anyway, your version replaces theirs. |
| Image taken off the profile, but not saved yet | Removed as soon as you save the profile. |
| Another profile chosen | You now act for @project. |
| Access to the profile lost | You can no longer use this profile. Choose another one. |
| Unsent text for a lost profile | You can no longer act for @project, so this can't be posted there. The text is still in this browser. |
| Rights changed by an owner | An owner has changed what you can do for @project. You can no longer: read private mentions. |
| Role changed by an owner | Your role for @project is now: Editor. You can no longer: read posts to followers; read private mentions; 9 more things. Team in the settings shows everything. |
| Before somebody gains private mentions | This includes all private mentions so far, not only new ones. You can't take back what has been read. |
| Nobody can be invited by a handle | @dave can't be invited. The profile has to be on this server and belong to one person alone. |
| After an invitation | Invited for 24 hours. Fedis sends no message, so tell @dave to look under Settings, Team. |
| Invitation expired, withdrawn or used | This invitation has ended. Ask for a new one. |
| Last owner wants to leave | Nobody else could manage this profile then. Make somebody an owner first. |
| No live connection for 15 seconds | There is no live connection. New posts can take longer to appear. |
| Nothing found | Fedis found nothing for “rust”. |
| Person or address not found | Fedis can't find @dave@peer.test. Check it for mistakes. The other server may also be out of reach or blocked here. |
| Search with a mistake | Fedis doesn't understand this search. Quotation marks come in pairs, and operators need a word next to them. |
| Following a hashtag | You follow #garden now. Public posts with it appear in Home. |
| Empty home | Follow someone to fill this page. Search by name or handle. |
| Home still in preparation | Fedis is still preparing this page. Try again in a moment. |
| Case changed by a colleague | Someone else changed this case. This is its current state. |
| Case gone or without the right to it | This case is gone, or your staff rights don't cover it. |
| Before a look at restricted posts | Not everyone can read some of these posts. Fedis records who opens which one, so open only what you need. |
| Case closed | Case closed. |
| Before a warning | The owners receive a notice with the reason and rules of this case. Nothing else changes. |
| Before staff remove a post | Nobody can read the post any more. Fedis asks other servers to delete their copies, and those don't come back. |
| Before staff remove a remote post | Nobody can read the post here any more. This is final, because Fedis won't accept it again. It stays on peer.test. |
| Before media are covered | Images and videos in the post stay hidden until somebody opens them. |
| Before a profile is limited | Search and public feeds hide the profile. Followers keep seeing it. People have to approve its new follows. |
| Before a profile is suspended | The profile and its posts disappear. Its members can no longer use it, but keep their other profiles. |
| Before a login is frozen | This person is signed out everywhere and can't sign in again. What the profiles have published stays. |
| Who hears of a decision here | The owners can appeal for 20 days. They learn neither who decided nor who reported this. |
| Who hears of one about a remote profile | Nobody is notified, neither the profile nor its server. |
| Same decision holds already | This already applies. With a second decision it lasts until both have been lifted. |
| Case decided and closed | @dave limited. Case closed. |
| Decided, but not closed | @dave limited. The case is still open. Fedis isn't answering. |
| Decision without an answer | Fedis hasn't confirmed this decision. Try again. It counts only once. |
| Something else chosen after that | Your last decision has arrived after all. Check it and go on. |
| Colleague was faster with a decision | Nothing was decided. This case or this profile has changed since you read it. Check it and go on. |
| Decision without the right to it | Nothing was decided. Your staff rights don't cover this decision, or somebody else was faster. |
| Login with a profile out of reach | Your staff rights don't cover every profile of this login, so you can't freeze it. |
| Before an appeal is answered | The affected person reads your answer, but not who has given it. Nobody can change it or appeal this decision again. |
| Before a removal is taken back | The post returns to its address with its likes, boosts and replies. Copies on other servers don't come back. |
| Appeal against a decision that was lifted | This decision was lifted already. Approving the appeal changes nothing else. |
| Appeal against the own decision | You made this decision yourself. Let a colleague answer the appeal if you can. |
| Appeal approved, but limited twice | Appeal approved. The restriction remains for another reason. |
| Colleague was faster with an appeal | This appeal had been answered already. This is its current state. |
| Reason corrected by a colleague | Someone else has corrected this case since you began. It now says: Spam. If you save again, your choice replaces theirs. |
| Close with an open correction | Save the reason first, or cancel the correction. |
| Staff login ended next to the queue | Your login for staff work has ended. This page stays as it was until you confirm that it's you. |
| Staff page without a recent login | Staff work needs a login from the last five minutes. It then lasts for half an hour. |
| Login without staff rights | This login has no staff rights for @alex. Use your own. |
| Staff rights withdrawn during the work | Your staff rights don't cover this any more. Ask whoever runs this server. |
| Settings saved | Texts saved. Visitors see them now. |
| Before a report | This goes to the moderators of this server. Nobody tells @dave. |
| Before a report leaves this server | peer.test then gets your comment and the selected posts, but not your name. Both can still show who sent the report. |
| Selected post gone before the report was sent | A post you selected is gone or no longer visible to you. The report doesn't contain it any more. |
| Report refused because of that | Nothing was sent. Check the report and send it again. |
| Report without an answer | Fedis hasn't confirmed the report. It may have arrived. If you send it again, the moderators can get it twice. |
| Report sent | The moderators of this server have your report. It is on its way to peer.test as well. |
| Rule changed by a colleague | Someone else has changed this rule since you began. It now says: “Be polite” If you save anyway, your version replaces it. |
| Rule retired by a colleague | Someone else has retired this rule. Your text is still here, and you can add it as a new rule. |
| Before a rule is retired | Visitors no longer see it, and new reports can't name it. Cases keep its words. It can't come back, you can only add it as a new rule. |
| Before sign-up opens | Anyone who confirms an email address can then create an account and post at once. Nobody approves it first, so expect more reports. If you close sign-up later, these accounts stay. |
| Sign-up without mail delivery | This server can't send email, so nobody could confirm an address. An operator has to set up mail delivery before you can open sign-up. |

A refused value keeps its place. Its field names the problem and takes the
focus. Everything else that goes wrong stands above the button.

A visitor finds a button to sign in below the text for a missing or hidden post or
profile. It is there in both cases, so it reveals nothing.

Never show a status code, an internal name or an apology. Mention the text
only while the page holds some. [`explain`](../web/src/words/failures.ts) turns
a failed request into these texts in both languages.

## Accessibility

Meet [WCAG 2.2](https://www.w3.org/TR/WCAG22/) level AA.

- Everything works by keyboard and with a screen reader. Mark lists of
  posts up as articles with headings. After navigation, move the focus to
  the page title.
- Announce new posts and results politely. Never move the focus for them.
- Controls measure at least 44 by 44 px. Content fits at 320 px width and
  at 200% zoom without scrolling sideways.
- Show focus with a 3 px pine outline. Support forced colors and text
  that runs right to left. Forced colors remove backgrounds and shadows,
  so a button that stands on its own also needs a border.
- Use the reference's [keys](https://github.com/mastodon/mastodon/blob/v5.0.4/app/javascript/mastodon/features/keyboard_shortcuts/index.jsx#L41-L128),
  such as `j` and `k` to move, `r` to reply, `q` to quote, `b` to boost, `f` to like
  and `/` to search. `?` lists them. One switch turns single-key shortcuts off. `u`
  undoes the last step while its notice is visible, because the button can be far away.
