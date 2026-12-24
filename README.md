https://github.com/user-attachments/assets/767666b4-9b2d-4ea0-8a4c-f3c447f04c40

# Sunbird Chat Summaries

Summarize Discord channels in seconds using Gemini AI, built natively for [Sunbird](https://github.com/sunbird-tools/sunbird).

## Install

1. Download `chat-summaries.wasm` from the [Releases](https://github.com/komi-juru/sunbird-chat-summaries/releases/latest) page.
2. Put it in your Sunbird plugins folder:
   - **Windows**: `%LOCALAPPDATA%\DiscordPhoenix\sunbird\plugins\`
3. Restart or reload plugins in Sunbird.

## Setup

1. Open **Sunbird Settings → Plugins → Chat Summaries**.
2. Paste your **Gemini API Key** (free key available at [Google AI Studio](https://aistudio.google.com)).
3. *(Optional)* Change the **Language** (defaults to your Discord language), set a **Discord Webhook URL** to send summaries to a channel, or add a **Custom Prompt**.

## Usage

- Click the **book icon** in any channel header, right-click a channel → **Summarize Channel**, or press **`Alt+Shift+S`**.
- Pick what to summarize:
  - **Count**: Latest 100 – 2,000 messages
  - **Time**: Last 1 – 24 hours
  - **Unread**: Messages since your last read marker
  - **New**: Messages since your last summary in that channel
- Click **Summarize** to generate **Topics**, **Time**, **TL;DR**, and **Decisions** tabs at once. Mentions are clickable, recent summaries are saved in **History**, and you can send any tab to your Discord webhook.
- Right-click any channel → **Auto-Summarize** (or open **Manage Auto-Summarize Channels** in plugin settings) to automatically summarize new messages on a schedule (1 – 24 hours) or message count (100 – 500 messages), saved to **History** and optionally sent to your Discord webhook.
