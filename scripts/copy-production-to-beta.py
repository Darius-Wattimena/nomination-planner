"""
Copies the planner data of production into the beta database, which then migrates it on its next start.
Production is only read. Asks for the database user and its password, so they are never stored or shown.
The user needs to read new-bnplanner and write bnplanner2.

    python scripts/copy-production-to-beta.py

Afterwards restart the beta backend:
    aws elasticbeanstalk restart-app-server --profile admin --region eu-west-1 --environment-name bnplanner-beta
"""

import getpass
from urllib.parse import quote_plus

from pymongo import MongoClient

HOST = "cluster0.ewrbm.mongodb.net"
PRODUCTION_DB = "new-bnplanner"
BETA_DB = "bnplanner2"

# What the planner keeps. Not the logins and sessions (beta has its own osu! application), and not where following osu!
# stopped, as beta follows osu! on its own.
COLLECTIONS = ["beatmaps", "users", "discord"]


user = input("Database user (Enter for bnplanner-beta): ").strip() or "bnplanner-beta"
password = getpass.getpass(f"Password of {user}: ")
client = MongoClient(f"mongodb+srv://{quote_plus(user)}:{quote_plus(password)}@{HOST}/?authSource=admin&appName=copy-to-beta")
production = client[PRODUCTION_DB]
beta = client[BETA_DB]

for name in COLLECTIONS:
    documents = list(production[name].find())
    beta[name].delete_many({})
    if documents:
        beta[name].insert_many(documents)
    print(f"{name:<10} {len(documents):>6} copied")

# Start over with the migration, so the next start reads the copied beatmaps and copies them into beatmaps2
beta["beatmaps2"].delete_many({})
beta["migrations"].delete_many({"_id": "beatmaps2"})
print("beatmaps2 emptied, the migration starts again on the next start")
print("Done. Restart the beta backend so it loads the copied data.")
