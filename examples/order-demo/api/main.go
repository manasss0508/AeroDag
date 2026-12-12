// A small backend API that uses the workflow engine.
//
//	POST /orders       start a new order  -> returns its id
//	GET  /orders/{id}  check an order     -> processing / completed / failed
//
// Run: go run ./api
package main

import (
	"encoding/json"
	"errors"
	"log"
	"net/http"

	"github.com/yourorg/workflow-engine/sdk/client-sdk"
)

func main() {
	// Connect to the engine once, when the API starts.
	engine, err := client.New("localhost:7233")
	if err != nil {
		log.Fatal(err)
	}

	// Start a new order.
	http.HandleFunc("POST /orders", func(w http.ResponseWriter, r *http.Request) {
		var order map[string]any
		if err := json.NewDecoder(r.Body).Decode(&order); err != nil {
			reply(w, http.StatusBadRequest, map[string]any{"error": "invalid JSON"})
			return
		}

		// Ask the engine to run the "create_order" workflow with this order.
		// It returns straight away; the worker does the steps in the background.
		run, err := engine.ExecuteWorkflow(r.Context(), "create_order", 1, order)
		if err != nil {
			reply(w, http.StatusInternalServerError, map[string]any{"error": err.Error()})
			return
		}

		// The workflow id doubles as the order id.
		reply(w, http.StatusAccepted, map[string]any{"order_id": run.WorkflowID, "status": "processing"})
	})

	// Check an order.
	http.HandleFunc("GET /orders/{id}", func(w http.ResponseWriter, r *http.Request) {
		workflow, err := engine.GetWorkflow(r.Context(), r.PathValue("id"), false)
		if errors.Is(err, client.ErrNotFound) {
			reply(w, http.StatusNotFound, map[string]any{"error": "order not found"})
			return
		}
		if err != nil {
			reply(w, http.StatusInternalServerError, map[string]any{"error": err.Error()})
			return
		}

		reply(w, http.StatusOK, map[string]any{
			"order_id": workflow.ID,
			"status":   workflow.Status, // RUNNING, COMPLETED, FAILED or CANCELLED
			"result":   workflow.Output, // the `output:` from the YAML, once completed
			"error":    workflow.Error,  // why it failed, if it did
		})
	})

	log.Println("API listening on http://localhost:3000")
	log.Fatal(http.ListenAndServe(":3000", nil))
}

func reply(w http.ResponseWriter, status int, body any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(body)
}

// More things the client SDK can do, when you need them:
//
//	engine.WaitForCompletion(ctx, id)                     // wait for the result instead of polling
//	engine.CancelWorkflow(ctx, id, "reason")              // stop an order that is still running
//	engine.ExecuteWorkflow(ctx, name, 1, input,
//	    client.WithIdempotencyKey("checkout-42"))         // safe to send twice, runs once
