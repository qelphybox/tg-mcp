# Dictator's Telegram actions against tg-mcp

Source: [TelegramMessenger/Dictator](https://github.com/TelegramMessenger/Dictator) at `0f8d55d`, `Packages/LocalAgent/Sources/LocalAgent/Resources/telegram-tools.json`: 351 actions in 17 groups. Dictator is a macOS app that runs an agent next to Telegram for macOS and drives the desktop client itself (its UI, accessibility tree, local files, the Mac), so a large part of its catalogue has no MTProto equivalent at all.

Every action is sorted into one bucket. `rule` is Dictator's default (`allow` runs, `confirm` asks the user first).

| Bucket | Count | What it means for tg-mcp |
|---|---|---|
| HAVE | 24 | Nothing to do (some are a field or parameter of an existing tool). |
| READ | 50 | Candidates, by #26's bar: extend an existing tool before adding one. Most are already listed in #95–#97. |
| WRITE | 17 | Candidates for #94/#95 on the `write` Scope of ADR-0010 (#149). |
| ORG | 24 | Candidates for #93 on `write`. |
| ASK | 25 | Technically possible; each touches something a past decision ruled out or never weighed. |
| NEVER | 94 | Out by ADR-0005/ADR-0010 (forwarding, group admin, join/leave, contacts, profile, privacy, account-level, payments, bot buttons). Doing them means superseding ADR-0010. |
| LOCAL | 115 | No server-side equivalent: UI, Mac, Dictator's add-ons, webviews, the desktop cache, call audio. |
| MODEL | 2 | Not a tool's job. |

## HAVE: Already covered by tg-mcp

| Action | Group | Rule | Note |
|---|---|---|---|
| `my_profile` | account | allow | get_chat_info / whoami |
| `chat_info` | chats | allow | get_chat_info / whoami |
| `list_chats` | chats | allow | list_chats (`unread_only`) |
| `list_folders` | chats | allow | whoami `chat_folders` |
| `search_chats` | chats | allow | find_chats |
| `unread_chats` | chats | allow | list_chats (`unread_only`) |
| `chat_members` | groups | allow | get_members |
| `download_media` | media | allow | get_media `download` |
| `start_download` | media | allow | get_media `download` |
| `get_messages` | messages | allow | get_messages (`around_id`) |
| `list_topics` | messages | allow | get_chat_info `topics` |
| `message_context` | messages | allow | get_messages (`around_id`) |
| `message_link` | messages | allow | get_messages `link` |
| `read_comments` | messages | allow | get_messages `comments_of` |
| `read_messages` | messages | allow | get_messages (`around_id`) |
| `search_messages` | messages | allow | search_messages |
| `transcribe_voice` | messages | allow | get_media `transcribe` |
| `mark_read` | organize | allow | mark_read |
| `common_groups` | people | allow | get_chat_info `common_chats` |
| `peer_trust_info` | people | allow | get_chat_info (`verified`, `scam`, `fake`, `premium`) |
| `draft_message` | writing | allow | save_draft |
| `react` | writing | confirm | react |
| `read_draft` | writing | allow | get_drafts |
| `send_message` | writing | confirm | send_message |

## READ: Read gaps (fit `read`)

| Action | Group | Rule | Note |
|---|---|---|---|
| `premium_limits` | account | allow | low value |
| `bot_commands` | bots | allow | get_chat_info for bots |
| `similar_bots` | bots | allow | #97 getChannelRecommendations / getBotRecommendations |
| `audience_stats` | chats | allow | #97 stats.* (channels/groups the Account admins) |
| `boost_status` | chats | allow | premium.* / payments.getGiveawayInfo, low value |
| `boosters` | chats | allow | premium.* / payments.getGiveawayInfo, low value |
| `chat_stats` | chats | allow | #97 stats.* (channels/groups the Account admins) |
| `inactive_chats` | chats | allow | channels.getInactiveChannels, low value |
| `message_stats` | chats | allow | #97 stats.* (channels/groups the Account admins) |
| `public_shares` | chats | allow | #97 stats.* (channels/groups the Account admins) |
| `unread_count` | chats | allow | list_chats/whoami: total counters |
| `voice_chat` | chats | allow | phone.getGroupCall: who is in it, no audio |
| `admin_log` | groups | allow | #97 channels.getAdminLog (own groups) |
| `giveaway_status` | groups | allow | premium.* / payments.getGiveawayInfo, low value |
| `member_info` | groups | allow | channels.getParticipant: one member role and join date |
| `my_boosts` | groups | allow | premium.* / payments.getGiveawayInfo, low value |
| `post_author` | groups | allow | get_messages: post signature / author |
| `featured_sticker_sets` | media | allow | low value |
| `search_sticker_sets` | media | allow | low value |
| `live_locations` | messages | allow | location media already in get_messages; a filter |
| `message_counts` | messages | allow | messages.getSearchCounters |
| `reaction_list` | messages | allow | #97 getMessageReactionsList |
| `read_receipts` | messages | allow | #97 getMessageReadParticipants/getOutboxReadDate |
| `resolve_link` | messages | allow | #97 resolveUsername / t.me links |
| `scheduled_messages` | messages | allow | #95 getScheduledHistory |
| `summarize_message` | messages | allow | messages.translateText / summary (Premium) |
| `translate` | messages | allow | messages.translateText / summary (Premium) |
| `unread_mentions` | messages | allow | #97 getUnreadMentions/getUnreadReactions |
| `news_feed` | news | allow | Telegram News tab: needs a TL layer grammers may not have |
| `search_news` | news | allow | #97 channels.searchPosts |
| `search_posts` | news | allow | #97 channels.searchPosts |
| `similar_channels` | news | allow | #97 getChannelRecommendations / getBotRecommendations |
| `chat_themes` | organize | allow | low value |
| `folder_links` | organize | allow | low value |
| `muted_chats` | organize | allow | list_chats filter (`muted` is already a field) |
| `notification_exceptions` | organize | allow | account.getNotifySettings / exceptions |
| `notification_settings` | organize | allow | account.getNotifySettings / exceptions |
| `saved_tags` | organize | allow | messages.getSavedReactionTags |
| `wallpapers` | organize | allow | low value |
| `collectible_info` | people | allow | low value |
| `contact_birthdays` | people | allow | #97 contacts.getBirthdays |
| `profile_photo` | people | allow | #97 photos.getUserPhotos |
| `recent_calls` | people | allow | messages.search phone calls filter |
| `search_public` | people | allow | #97 contacts.search (public), find_chats param |
| `list_stories` | stories | allow | #96 (reading marks a story viewed: stealth question) |
| `read_stories` | stories | allow | #96 (reading marks a story viewed: stealth question) |
| `search_stories` | stories | allow | #96, low value |
| `story_archive` | stories | allow | #96 (reading marks a story viewed: stealth question) |
| `story_viewers` | stories | allow | #96, low value |
| `sticker_sets` | writing | allow | low value |

## WRITE: Writes inside a Chat (fit `write`, ADR-0010)

| Action | Group | Rule | Note |
|---|---|---|---|
| `send_file` | media | confirm | #94 media; needs a decision on where bytes come from |
| `poll_option` | messages | confirm | #94 |
| `share_live_location` | messages | confirm | #94, lower value |
| `pin_message` | organize | confirm | #94 updatePinnedMessage / unpinAllMessages |
| `unpin_all` | organize | confirm | #94 updatePinnedMessage / unpinAllMessages |
| `close_poll` | writing | confirm | #94 |
| `delete_messages` | writing | confirm | #94 |
| `edit_message` | writing | confirm | #94 |
| `manage_scheduled` | writing | confirm | #95 |
| `send_checklist` | writing | confirm | #94, lower value |
| `send_custom_emoji` | writing | confirm | #94, lower value |
| `send_dice` | writing | confirm | #94, lower value |
| `send_location` | writing | confirm | #94, lower value |
| `send_poll` | writing | confirm | #94 |
| `send_sticker` | writing | confirm | #94, lower value |
| `update_checklist` | writing | confirm | #94, lower value |
| `vote_poll` | writing | confirm | #94 |

## ORG: Organizing the Account's own chat list and library (fit `write`, #93)

| Action | Group | Rule | Note |
|---|---|---|---|
| `dismiss_chat_bar` | chats | allow | low value |
| `reorder_sticker_sets` | media | confirm | personal sticker/GIF library, low value |
| `save_media` | media | allow | personal sticker/GIF library, low value |
| `saved_stickers` | media | confirm | personal sticker/GIF library, low value |
| `chat_translation` | messages | confirm | low value |
| `archive_chat` | organize | confirm | #93 |
| `archive_settings` | organize | confirm | account-wide defaults: borderline account-level |
| `create_folder` | organize | confirm | #93 updateDialogFilter (+ expected revision) |
| `delete_folder` | organize | confirm | #93 updateDialogFilter (+ expected revision) |
| `edit_folder` | organize | confirm | #93 updateDialogFilter (+ expected revision) |
| `folder_tags` | organize | confirm | #93 updateDialogFilter (+ expected revision) |
| `mark_all_read` | organize | confirm | #93 |
| `mark_unread` | organize | allow | #93 |
| `mute_chat` | organize | confirm | #93 |
| `name_saved_tag` | organize | confirm | #93 updateSavedReactionTag |
| `pin_chat` | organize | confirm | #93 |
| `reorder_folders` | organize | confirm | #93 updateDialogFilter (+ expected revision) |
| `set_chat_theme` | organize | confirm | visible to the other side, low value |
| `set_chat_wallpaper` | organize | confirm | visible to the other side, low value |
| `set_notifications` | organize | confirm | account-wide defaults: borderline account-level |
| `set_reaction_notifications` | organize | confirm | account-wide defaults: borderline account-level |
| `hide_stories` | stories | confirm | low value |
| `add_sticker_set` | writing | confirm | personal sticker/GIF library, low value |
| `remove_sticker_set` | writing | confirm | personal sticker/GIF library, low value |

## ASK: Needs a decision

| Action | Group | Rule | Note |
|---|---|---|---|
| `account_checkup` | account | allow | reading the Account's security surface hands an injected agent a map |
| `active_sessions` | account | allow | reading the Account's security surface hands an injected agent a map |
| `gift_code_info` | account | allow | payments reads |
| `privacy_settings` | account | allow | reading the Account's security surface hands an injected agent a map |
| `profile_gifts` | account | allow | payments reads |
| `stars_balance` | account | allow | payments reads |
| `stars_history` | account | allow | payments reads |
| `stars_subscriptions` | account | allow | payments reads |
| `web_sessions` | account | allow | reading the Account's security surface hands an injected agent a map |
| `business_links` | business | allow | Business reads |
| `business_settings` | business | allow | Business reads |
| `quick_replies` | business | allow | Business reads |
| `chat_settings` | chats | confirm | per-chat notify settings are ORG; protect_content/reactions/join_* are admin (NEVER) |
| `report` | chats | confirm | destructive or reaches people outside the dialog rule |
| `invite_link_joins` | groups | allow | admin reads of groups the Account runs |
| `invite_links` | groups | allow | admin reads of groups the Account runs |
| `join_requests` | groups | allow | admin reads of groups the Account runs |
| `removed_members` | groups | allow | admin reads of groups the Account runs |
| `suggested_posts` | groups | allow | admin reads of groups the Account runs |
| `poll_voters` | messages | allow | CHANGELOG: "who voted is never fetched" was a choice |
| `auto_delete` | organize | confirm | destructive or reaches people outside the dialog rule |
| `clear_history` | organize | confirm | destructive or reaches people outside the dialog rule |
| `delete_story` | stories | confirm | destructive or reaches people outside the dialog rule |
| `react_story` | stories | confirm | destructive or reaches people outside the dialog rule |
| `reply_story` | stories | confirm | destructive or reaches people outside the dialog rule |

## NEVER: On ADR-0010's never-list

| Action | Group | Rule | Note |
|---|---|---|---|
| `arrange_profile_gift` | account | confirm | profile / account-level |
| `hide_ads` | account | confirm | profile / account-level |
| `main_profile_tab` | account | confirm | profile / account-level |
| `my_profile_photos` | account | confirm | profile / account-level |
| `name_color` | account | confirm | profile / account-level |
| `personal_channel` | account | confirm | profile / account-level |
| `privacy_exceptions` | account | confirm | privacy / account-level |
| `profile_music` | account | confirm | profile / account-level |
| `quick_reaction` | account | confirm | profile / account-level |
| `set_emoji_status` | account | confirm | profile / account-level |
| `set_photo` | account | confirm | profile / account-level |
| `set_privacy` | account | confirm | privacy / account-level |
| `set_username` | account | confirm | profile / account-level |
| `update_profile` | account | confirm | profile / account-level |
| `usernames` | account | confirm | profile / account-level |
| `affiliate_programs` | bots | confirm | payments |
| `inline_query` | bots | allow | bot buttons / messaging bots without a dialog |
| `my_bots` | bots | confirm | bot buttons / messaging bots without a dialog |
| `press_button` | bots | confirm | bot buttons / messaging bots without a dialog |
| `send_inline_result` | bots | confirm | bot buttons / messaging bots without a dialog |
| `start_bot` | bots | confirm | bot buttons / messaging bots without a dialog |
| `chat_business_bot` | business | confirm | Business account settings |
| `create_business_link` | business | confirm | Business account settings |
| `create_quick_reply` | business | confirm | Business account settings |
| `delete_business_link` | business | confirm | Business account settings |
| `delete_quick_reply` | business | confirm | Business account settings |
| `disconnect_business_bot` | business | confirm | Business account settings |
| `edit_business_link` | business | confirm | Business account settings |
| `send_quick_reply` | business | confirm | Business account settings |
| `set_away_message` | business | confirm | Business account settings |
| `set_business_hours` | business | confirm | Business account settings |
| `set_business_intro` | business | confirm | Business account settings |
| `set_business_location` | business | confirm | Business account settings |
| `set_greeting_message` | business | confirm | Business account settings |
| `import_chat` | chats | confirm | writes history into a chat |
| `open_invoice_checkout` | chats | allow | payments |
| `payment_receipt` | chats | allow | payments |
| `add_members` | groups | confirm | group administration |
| `antispam_mistake` | groups | confirm | group administration |
| `channel_direct_messages` | groups | confirm | group administration |
| `chat_options` | groups | confirm | group administration |
| `chat_permissions` | groups | confirm | group administration |
| `communities` | groups | confirm | group administration |
| `convert_to_supergroup` | groups | confirm | group administration |
| `create_channel` | groups | confirm | group administration |
| `create_group` | groups | confirm | group administration |
| `create_topic` | groups | confirm | group administration |
| `delete_invite_link` | groups | confirm | group administration |
| `delete_member_messages` | groups | confirm | group administration |
| `edit_chat` | groups | confirm | group administration |
| `edit_invite_link` | groups | confirm | group administration |
| `edit_topic` | groups | confirm | group administration |
| `fact_check` | groups | confirm | group administration |
| `give_boost` | groups | confirm | payments |
| `group_sticker_set` | groups | confirm | group administration |
| `invite_link` | groups | confirm | group administration |
| `join_chat` | groups | confirm | joining or leaving |
| `leave_chat` | groups | confirm | joining or leaving |
| `member_tag` | groups | confirm | group administration |
| `remove_member` | groups | confirm | group administration |
| `restrict_member` | groups | confirm | group administration |
| `revenue` | groups | confirm | payments |
| `review_join_request` | groups | confirm | group administration |
| `review_suggested_post` | groups | confirm | group administration |
| `revoke_invite_link` | groups | confirm | group administration |
| `set_admin` | groups | confirm | group administration |
| `set_forum` | groups | confirm | group administration |
| `start_voice_chat` | groups | confirm | group administration |
| `topic_action` | groups | confirm | group administration |
| `add_shared_folder` | organize | confirm | joining or leaving |
| `default_auto_delete` | organize | confirm | privacy / account-level |
| `delete_chat` | organize | confirm | joining or leaving |
| `revoke_folder_link` | organize | confirm | joining or leaving |
| `share_folder` | organize | confirm | joining or leaving |
| `add_contact` | people | confirm | contacts |
| `block_user` | people | confirm | contacts |
| `clear_call_history` | people | confirm | contacts |
| `close_friends` | people | confirm | contacts |
| `contact_note` | people | confirm | contacts |
| `contact_photo` | people | confirm | contacts |
| `delete_contact` | people | confirm | contacts |
| `frequent_contacts` | people | confirm | contacts |
| `list_blocked` | people | allow | contacts |
| `list_contacts` | people | allow | contacts |
| `send_contact` | people | confirm | contacts |
| `suggest_birthday` | people | confirm | contacts |
| `edit_story` | stories | confirm | publishing as the Account outside a dialog |
| `post_story` | stories | confirm | publishing as the Account outside a dialog |
| `show_story_on_profile` | stories | confirm | publishing as the Account outside a dialog |
| `story_albums` | stories | confirm | publishing as the Account outside a dialog |
| `story_stealth` | stories | confirm | privacy / account-level |
| `forward_messages` | writing | confirm | forwarding |
| `my_sticker_sets` | writing | confirm | publishing as the Account outside a dialog |
| `send_as` | writing | confirm | group administration |

## LOCAL: Needs the desktop client: impossible on a server

| Action | Group | Rule | Note |
|---|---|---|---|
| `call` | account | confirm | calls need the VoIP audio stack |
| `export_stars_history` | account | confirm | desktop player, Finder, local files |
| `switch_account` | account | confirm | Mac location, styled QR, multi-account UI, News tab tuning |
| `addon_apply` | addons | confirm | Dictator add-ons |
| `addon_capabilities` | addons | allow | Dictator add-ons |
| `addon_check` | addons | allow | Dictator add-ons |
| `addon_edit_installed` | addons | confirm | Dictator add-ons |
| `addon_history` | addons | allow | Dictator add-ons |
| `addon_inspect` | addons | allow | Dictator add-ons |
| `addon_list` | addons | allow | Dictator add-ons |
| `addon_new` | addons | allow | Dictator add-ons |
| `addon_preview` | addons | allow | Dictator add-ons |
| `addon_read` | addons | allow | Dictator add-ons |
| `addon_remove` | addons | confirm | Dictator add-ons |
| `addon_request_permission` | addons | confirm | Dictator add-ons |
| `addon_rollback` | addons | confirm | Dictator add-ons |
| `addon_set_enabled` | addons | confirm | Dictator add-ons |
| `addon_test` | addons | allow | Dictator add-ons |
| `addon_write` | addons | allow | Dictator add-ons |
| `clear_recent_searches` | chats | confirm | drives the app window |
| `current_screen` | chats | allow | drives the app window |
| `export_chat_html` | chats | confirm | desktop player, Finder, local files |
| `join_voice_chat` | chats | confirm | calls need the VoIP audio stack |
| `open_chat` | chats | allow | drives the app window |
| `open_in_app` | chats | allow | drives the app window |
| `open_media` | chats | allow | drives the app window |
| `open_profile` | chats | allow | drives the app window |
| `open_qr_studio` | chats | allow | drives the app window |
| `recent_searches` | chats | allow | drives the app window |
| `select_messages` | chats | allow | drives the app window |
| `show_chat_search` | chats | allow | drives the app window |
| `show_folder` | chats | allow | drives the app window |
| `show_search` | chats | allow | drives the app window |
| `call_control` | media | allow | calls need the VoIP audio stack |
| `call_state` | media | allow | calls need the VoIP audio stack |
| `download_control` | media | allow | desktop player, Finder, local files |
| `downloads` | media | allow | desktop player, Finder, local files |
| `end_call` | media | confirm | calls need the VoIP audio stack |
| `export_chat` | media | confirm | desktop player, Finder, local files |
| `leave_voice_chat` | media | confirm | calls need the VoIP audio stack |
| `player_control` | media | allow | desktop player, Finder, local files |
| `player_state` | media | allow | desktop player, Finder, local files |
| `reveal_download` | media | allow | desktop player, Finder, local files |
| `screenshot` | media | allow | desktop player, Finder, local files |
| `voice_chat_control` | media | allow | calls need the VoIP audio stack |
| `voice_chat_state` | media | allow | calls need the VoIP audio stack |
| `do_not_translate` | messages | confirm | desktop app settings |
| `my_location` | messages | confirm | Mac location, styled QR, multi-account UI, News tab tuning |
| `close_mini_app` | miniapps | allow | webview automation |
| `mini_app_button` | miniapps | allow | webview automation |
| `mini_app_click` | miniapps | allow | webview automation |
| `mini_app_read` | miniapps | allow | webview automation |
| `mini_app_script` | miniapps | confirm | webview automation |
| `mini_app_scroll` | miniapps | allow | webview automation |
| `mini_app_type` | miniapps | confirm | webview automation |
| `mini_apps` | miniapps | allow | webview automation |
| `news_feedback` | news | allow | Mac location, styled QR, multi-account UI, News tab tuning |
| `news_interests` | news | allow | Mac location, styled QR, multi-account UI, News tab tuning |
| `app_appearance` | organize | allow | desktop app settings |
| `app_icon` | organize | allow | desktop app settings |
| `app_language` | organize | allow | desktop app settings |
| `app_settings` | organize | allow | desktop app settings |
| `app_version` | organize | allow | desktop app settings |
| `create_app_theme` | organize | allow | desktop app settings |
| `notification_sounds` | organize | confirm | desktop app settings |
| `open_setting` | organize | allow | drives the app window |
| `remove_app_theme` | organize | confirm | desktop app settings |
| `saved_messages_view` | organize | allow | drives the app window |
| `search_settings` | organize | allow | desktop app settings |
| `set_app_appearance` | organize | allow | desktop app settings |
| `set_app_language` | organize | confirm | desktop app settings |
| `set_app_settings` | organize | confirm | desktop app settings |
| `loom_check` | screen | allow | accessibility / Loom UI editing |
| `loom_current_screen` | screen | allow | accessibility / Loom UI editing |
| `loom_docs` | screen | allow | accessibility / Loom UI editing |
| `loom_edit_screen` | screen | allow | accessibility / Loom UI editing |
| `loom_goto` | screen | allow | accessibility / Loom UI editing |
| `loom_history` | screen | allow | accessibility / Loom UI editing |
| `loom_list_screens` | screen | allow | accessibility / Loom UI editing |
| `loom_pending_changes` | screen | allow | accessibility / Loom UI editing |
| `loom_read_components` | screen | allow | accessibility / Loom UI editing |
| `loom_read_screen` | screen | allow | accessibility / Loom UI editing |
| `loom_redo` | screen | allow | accessibility / Loom UI editing |
| `loom_render` | screen | allow | accessibility / Loom UI editing |
| `loom_revert_components` | screen | allow | accessibility / Loom UI editing |
| `loom_revert_screen` | screen | allow | accessibility / Loom UI editing |
| `loom_strings` | screen | allow | accessibility / Loom UI editing |
| `loom_undo` | screen | allow | accessibility / Loom UI editing |
| `loom_version` | screen | allow | accessibility / Loom UI editing |
| `loom_write_components` | screen | allow | accessibility / Loom UI editing |
| `loom_write_screen` | screen | allow | accessibility / Loom UI editing |
| `ui_action` | screen | confirm | accessibility / Loom UI editing |
| `ui_focus` | screen | allow | accessibility / Loom UI editing |
| `ui_press` | screen | confirm | accessibility / Loom UI editing |
| `ui_scroll` | screen | allow | accessibility / Loom UI editing |
| `ui_set_value` | screen | confirm | accessibility / Loom UI editing |
| `ui_snapshot` | screen | allow | accessibility / Loom UI editing |
| `auto_download` | storage | allow | local cache and network of the desktop app |
| `clear_cache` | storage | confirm | local cache and network of the desktop app |
| `network_usage` | storage | confirm | local cache and network of the desktop app |
| `set_auto_download` | storage | confirm | local cache and network of the desktop app |
| `set_keep_media` | storage | confirm | local cache and network of the desktop app |
| `storage_usage` | storage | allow | local cache and network of the desktop app |
| `widget_click` | widgets | allow | Loom chat widgets |
| `widget_keys` | widgets | allow | Loom chat widgets |
| `widget_read` | widgets | allow | Loom chat widgets |
| `widget_script` | widgets | allow | Loom chat widgets |
| `widgets_list` | widgets | allow | Loom chat widgets |
| `delete_shortcut` | writing | confirm | Dictator's assistant shortcuts |
| `list_shortcuts` | writing | allow | Dictator's assistant shortcuts |
| `pin_shortcut` | writing | allow | Dictator's assistant shortcuts |
| `qr_code` | writing | confirm | Mac location, styled QR, multi-account UI, News tab tuning |
| `run_shortcut` | writing | confirm | Dictator's assistant shortcuts |
| `save_shortcut` | writing | allow | Dictator's assistant shortcuts |
| `shortcut_screen` | writing | allow | Dictator's assistant shortcuts |

## MODEL: The model does it itself

| Action | Group | Rule | Note |
|---|---|---|---|
| `batch` | chats | allow | clients call tools in parallel |
| `recognize_text` | chats | allow | get_media `view` gives the model the image |

## Against the issue tracker (2026-12-06)

Which candidates (READ, WRITE, ORG, ASK) an open issue already covers, and which none does.

### Covered

- #93 (organize): `mark_unread`, `mute_chat`, `archive_chat`, `pin_chat`, `create_folder`, `edit_folder`, `delete_folder`, `reorder_folders`, `name_saved_tag`.
- #94 (more writes): `edit_message`, `delete_messages`, `pin_message`, `send_poll`, `vote_poll`, `send_file`; mark mentions and reactions read.
- #95 (scheduled): `scheduled_messages`, `manage_scheduled`.
- #96 (stories): `list_stories`, `read_stories`, `story_archive`, `story_viewers`.
- #97 (read gaps): `unread_mentions`, `read_receipts`, `reaction_list`, `search_public`, `search_posts`, `similar_channels`, `admin_log`, `chat_stats`, `message_stats`, `audience_stats`, `public_shares`, `profile_photo`, `contact_birthdays`; `resolve_link` for usernames only.

### In no issue

- Reads worth a parameter or a field: `saved_tags` (#93 renames tags nobody can read), `notification_settings` and `notification_exceptions` (the read side of #93's mute), `message_counts` (`messages.getSearchCounters`), `member_info` (`channels.getParticipant`), `bot_commands`, `post_author`, `unread_count` and `muted_chats` (`list_chats`), `resolve_link` for invite and message links (`messages.checkChatInvite`, `t.me/c/…`), `similar_bots`, `recent_calls`.
- Reads that need research first: `news_feed`, `search_news` (Telegram's News tab: which TL layer, and whether grammers has it).
- Writes next to #94: `close_poll`, `poll_option`, `unpin_all`; lower value: `send_location`, `share_live_location`, `send_sticker`, `send_custom_emoji`, `send_dice`, `send_checklist`, `update_checklist`.
- Organizing next to #93: `mark_all_read`, `folder_tags`, `hide_stories` (with #96); account-wide defaults (`set_notifications`, `set_reaction_notifications`, `archive_settings`) are borderline account-level; lower value: the sticker and GIF library, `set_chat_theme`, `set_chat_wallpaper`, `dismiss_chat_bar`, `chat_translation`.
- Low value reads: boosts and giveaways, `voice_chat`, `inactive_chats`, sticker sets, themes, wallpapers, `folder_links`, `collectible_info`, `premium_limits`, `live_locations`, `search_stories`.
- Every ASK action. Some contradict a recorded decision: `poll_voters` (#62: who voted is never fetched), `react_story` / `reply_story` / `delete_story` (#96 open question 2), `clear_history` / `auto_delete` (#94 open question 2 on irreversible deletes). The rest were never weighed: the Account's security surface (`active_sessions`, `web_sessions`, `account_checkup`, `privacy_settings`), Stars and gifts, Business reads, admin reads of the Account's groups (`removed_members`, `join_requests`, `invite_links`, `invite_link_joins`, `suggested_posts`; `admin_log` is already in #97, so one decision should cover them all), `report`, and `chat_settings` (its notification part is #93, the rest is group administration).

### Tracker hygiene found on the way

- `.out-of-scope/scheduled-messages.md` and `.out-of-scope/stories.md` are still on `main`, though #95 and #96 say they were removed.
- ADR-0010 is not on `main` yet (#149 links it on another branch), while #93–#97's open questions still speak of the `send` / `organize` Scopes, the Send allow-list and map #81 (closed as not planned). They need re-triage on `write` once #149 lands.
- #93–#99 are all `needs-triage`: none is ready for an agent.
