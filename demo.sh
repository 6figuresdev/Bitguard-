#!/usr/bin/env bash
# Usage: ./demo.sh 0     push Reflector's price (spread ~0, aims for Normal)
#        ./demo.sh 2     push +2% (warn band, Degraded)
#        ./demo.sh 5     push +5% (past trip line, Tripped)
#        ./demo.sh -5    push -5%
set -euo pipefail
PCT="${1:-0}"
REFL=CCYOZJCOPG34LLQQ7N24YXBM7LL62R7ONMZ3G6WZAAYPB5OYKOMJRN63
S="--source alice --network testnet"
P=$(stellar contract invoke --id "$REFL" $S -- lastprice --asset '{"Other":"BTC"}' 2>/dev/null \
    | python3 -c "import sys,json;print(json.load(sys.stdin)['price'])")
NEW=$(python3 -c "print($P//10**6*(100+$PCT)//100)")
echo "Reflector price (14 dec): $P"
echo "Pushing (8 dec): $NEW  = Reflector ${PCT}%"
stellar contract invoke --id bitguard $S -- admin_push_price --price "$NEW" --exponent -8 --timestamp "$(date +%s)"
stellar contract invoke --id bitguard $S -- refresh
stellar contract invoke --id bitguard $S -- get_price
