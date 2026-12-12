# Example: an order API using the workflow engine

Three small pieces:

| File | What it does |
|---|---|
| `workflows/create_order.yaml` | the steps of an order and the order they run in |
| `worker/main.go` | the code for each step |
| `api/main.go` | a web API: start an order, check an order |

```
validate_order ──► charge_payment ──┐
              └──► reserve_stock ───┴──► send_email
```

## Run it

Start Postgres and the engine first (from the project root: `make db-up`, then `make engine`). Then:

```bash
go run ./worker     # terminal 2
go run ./api        # terminal 3
```

## Try it

Place an order:
```bash
curl -X POST localhost:3000/orders \
  -d '{"email":"ada@example.com","items":[{"name":"book","price":12.5},{"name":"pen","price":2}]}'
```
```json
{"order_id":"5f1c...","status":"processing"}
```

Check it (use the `order_id` you got back):
```bash
curl localhost:3000/orders/5f1c...
```
```json
{"order_id":"5f1c...","status":"COMPLETED","result":{"total":14.5,"payment_id":"pay_123","reservation_id":"res_456"},"error":""}
```

A failing order (over 1000 is declined):
```bash
curl -X POST localhost:3000/orders -d '{"email":"ada@example.com","items":[{"name":"tv","price":1500}]}'
```
Checking it shows `"status":"FAILED"` with `"error"` saying the card was declined.

Open http://localhost:8080 to see each order's steps in the console.
