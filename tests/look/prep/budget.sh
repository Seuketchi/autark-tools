#!/bin/sh
# The Budget page: a plan with a paycheck twice a month (the last payday two days ago), four items falling due over
# the next eleven days, the first purchases of the payday, and meter readings with a billing cycle that ends in the
# payday, so that the electricity bill is one more estimated item. Everything is relative to today, so the shot lies
# inside a payday whenever it is taken.
# EMPTY=1 writes a plan with no paydays, to shoot the page with nothing set.
config=${XDG_CONFIG_HOME:-$HOME/.config}/autark
data=${XDG_DATA_HOME:-$HOME/.local/share}/autark-budget
mkdir -p "$config" "$data"
if [ -n "${EMPTY:-}" ]; then
  printf '[finance]\npay_days = []\n' >"$config/budget.toml"
  exit 0
fi
dom() { date -d "$1" +%-d; }
cat >"$config/budget.toml" <<TOML
[electric]
billing_day = $(( $(dom "+11 days") > 28 ? 28 : $(dom "+11 days") ))

[finance]
pay_days = [$(dom "-2 days"), $(dom "+13 days")]
paycheck = 18000
categories = ["Food", "Transport", "Load", "Fun"]

[[finance.item]]
name = "Rent"
kind = "bill"
amount = 6500
every = "month"
day = $(dom "+2 days")

[[finance.item]]
name = "Internet"
kind = "bill"
amount = 1499
every = "month"
day = $(dom "+5 days")

[[finance.item]]
name = "Phone"
kind = "bill"
amount = 699
every = "month"
day = $(dom "+8 days")

[[finance.item]]
name = "Laptop"
kind = "installment"
amount = 2500
every = "month"
day = $(dom "+11 days")
times = 10
TOML
for back in 1 2 3; do
  printf '{"date":"%s","amount":%s,"category":"Food"}\n' "$(date -d "$back days ago" +%F)" "$((80 + back * 45))" >>"$data/spending.jsonl"
done
printf '{"date":"%s","amount":120,"category":"Transport"}\n' "$(date +%F)" >>"$data/spending.jsonl"
for back in 8 6 4 2; do
  printf '{"date":"%s","kwh":%s}\n' "$(date -d "$back days ago" +%F)" "$((1200 - back * 7))" >>"$data/readings.jsonl"
done
