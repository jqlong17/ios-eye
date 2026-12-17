#!/usr/bin/env python3
"""
Reversible 3-tier fixture seeder for PobBot Simulator stress matrix testing.
Usage:
  seed-pobbot-matrix.py backup
  seed-pobbot-matrix.py seed --count 200
  seed-pobbot-matrix.py restore
"""
import argparse
import os
import shutil
import sqlite3
import subprocess
import time
import uuid

BACKUP_DIR = "/tmp/ios-eye-pobbot-matrix-backup"


def get_data_dir(target: str, bundle: str) -> str:
    out = subprocess.check_output(
        ["xcrun", "simctl", "get_app_container", target, bundle, "data"],
        text=True,
    ).strip()
    return out


def backup(data_dir: str):
    if os.path.exists(BACKUP_DIR):
        shutil.rmtree(BACKUP_DIR)
    os.makedirs(BACKUP_DIR, exist_ok=True)
    app_sup = os.path.join(data_dir, "Library", "Application Support", "PobBot")
    bots_dir = os.path.join(data_dir, "Documents", "PobBotVault", "PobBot", "助手与团队")
    shutil.copytree(app_sup, os.path.join(BACKUP_DIR, "PobBot"))
    shutil.copytree(bots_dir, os.path.join(BACKUP_DIR, "bots"))


def restore(data_dir: str):
    if not os.path.exists(BACKUP_DIR):
        return
    app_sup = os.path.join(data_dir, "Library", "Application Support", "PobBot")
    bots_dir = os.path.join(data_dir, "Documents", "PobBotVault", "PobBot", "助手与团队")
    if os.path.exists(app_sup):
        shutil.rmtree(app_sup)
    if os.path.exists(bots_dir):
        shutil.rmtree(bots_dir)
    shutil.copytree(os.path.join(BACKUP_DIR, "PobBot"), app_sup)
    shutil.copytree(os.path.join(BACKUP_DIR, "bots"), bots_dir)


def seed(data_dir: str, count: int):
    # Always start from clean backup so tiers don't accumulate stale rows
    restore(data_dir)
    db_path = os.path.join(data_dir, "Library", "Application Support", "PobBot", "pobbot.sqlite")
    bots_dir = os.path.join(data_dir, "Documents", "PobBotVault", "PobBot", "助手与团队")

    # Keep existing 默认助手 (and 会议秘书 if count >= 2); remove extra bots if count < existing
    existing_dirs = sorted(
        d for d in os.listdir(bots_dir) if os.path.isdir(os.path.join(bots_dir, d))
    )
    extra_needed = max(0, count - len(existing_dirs))

    conn = sqlite3.connect(db_path)
    cur = conn.cursor()
    # Fetch one existing session's host_id/executor_id so schema constraints match 100%
    row = cur.execute(
        "SELECT host_kind, host_id, executor_kind, executor_id FROM sessions LIMIT 1"
    ).fetchone()
    host_kind, host_id, exec_kind, exec_id = row if row else ("phone", "sim-phone", "native", "deepseek")

    now_ms = int(time.time() * 1000)
    # Keep 默认助手 pinned at top so open_default_chat is directly reachable across all tiers
    cur.execute(
        "UPDATE sessions SET is_pinned = 1, last_message_at_ms = ? WHERE bot_slug = 'default'",
        (now_ms + 60_000,),
    )
    for i in range(1, extra_needed + 1):
        slug = f"matrix-bot-{i:03d}"
        name = f"压测助手 {i:03d}"
        bdir = os.path.join(bots_dir, name)
        os.makedirs(bdir, exist_ok=True)
        with open(os.path.join(bdir, "设定.md"), "w", encoding="utf-8") as f:
            f.write(
                f"---\npob_type: bot_persona\nbot_slug: {slug}\ndisplay_name: {name}\n"
                f"scope_mode: focused\nallow_one_off_override: true\n---\n\n"
                f"# {name} · 设定\n\n专职 **压测场景 #{i}**，擅长处理多文档归档、长文本提炼与结构化分析。\n"
            )
        with open(os.path.join(bdir, "记忆.md"), "w", encoding="utf-8") as f:
            f.write(f"# {name} · 记忆\n\n- 已完成 {i} 轮基准测试沉淀。\n")

        sid = str(uuid.uuid4())
        ts = now_ms - i * 60_000
        hlc = f"{ts:016d}-0000-sim"
        cur.execute(
            """
            INSERT OR REPLACE INTO sessions
            (id, title, host_kind, host_id, executor_kind, executor_id, toolset_json,
             is_group, is_pinned, is_archived, latest_seq, updated_hlc, created_at_ms,
             bot_slug, last_message_at_ms)
            VALUES (?, ?, ?, ?, ?, ?, '[]', 0, ?, 0, 1, ?, ?, ?, ?)
            """,
            (sid, name, host_kind, host_id, exec_kind, exec_id, 1 if i <= 2 else 0, hlc, ts, slug, ts),
        )
        # Seed 1 markdown preview message so list row triggers plainPreviewText parsing realistically
        mid = str(uuid.uuid4())
        turn_id = str(uuid.uuid4())
        preview_md = f"## 阶段汇总 #{i}\\n\\n已完成 **架构压测** 与 SQLite 索引检查，详见 [[笔记/记录/压测-{i}]]。"
        cur.execute(
            """
            INSERT OR REPLACE INTO messages
            (id, session_id, turn_id, seq, client_msg_id, role, parts_json, created_at_ms, out_of_scope)
            VALUES (?, ?, ?, 1, ?, 'assistant', ?, ?, 0)
            """,
            (mid, sid, turn_id, f"seed-{i}", f'[{{"type":"text","text":"{preview_md}"}}]', ts),
        )

    conn.commit()
    conn.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["backup", "seed", "restore"])
    parser.add_argument("--count", type=int, default=2)
    args = parser.parse_args()

    target = os.environ.get("IOS_EYE_TARGET", "booted")
    bundle = os.environ.get("IOS_EYE_BUNDLE", "com.ruska.pobbot.dev")
    data_dir = get_data_dir(target, bundle)

    if args.action == "backup":
        backup(data_dir)
    elif args.action == "seed":
        seed(data_dir, args.count)
    elif args.action == "restore":
        restore(data_dir)


if __name__ == "__main__":
    main()
