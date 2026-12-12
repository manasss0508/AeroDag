// The worker runs the steps of the create_order workflow.
// The engine tells it which step to run and when.
//
// Run: go run ./worker
package main

import (
	"context"
	"errors"
	"log"
	"os"
	"os/signal"

	"github.com/yourorg/workflow-engine/sdk/worker-sdk"
)

// Order is the data every step receives.
type Order struct {
	Email string  `json:"email"`
	Items []Item  `json:"items"`
	Total float64 `json:"total"`
}

type Item struct {
	Name  string  `json:"name"`
	Price float64 `json:"price"`
}

func main() {
	// Each worker needs its own port. Set WORKER_PORT to run more than one.
	port := os.Getenv("WORKER_PORT")
	if port == "" {
		port = "50051"
	}

	w := worker.New(worker.Config{
		EngineAddr: "localhost:7233", // where the engine is
		ListenAddr: ":" + port,       // where this worker listens for steps to run
	})

	// Connect each step name in the YAML to a Go function.
	w.Register("validate_order", worker.Typed(validateOrder))
	w.Register("charge_payment", worker.Typed(chargePayment))
	w.Register("reserve_stock", worker.Typed(reserveStock))
	w.Register("send_email", worker.Typed(sendEmail))

	// Send the workflow definition to the engine.
	w.RegisterWorkflowFile("workflows/create_order.yaml")

	// Run until Ctrl+C.
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()
	if err := w.Run(ctx); err != nil {
		log.Fatal(err)
	}
}

// ---- The steps ------------------------------------------------------------
// Return an error to fail a step; the engine retries it (see `retry` in the YAML).
// Wrap it in worker.NonRetryable to fail the order straight away instead.

func validateOrder(ctx context.Context, order Order) (Order, error) {
	if len(order.Items) == 0 {
		return order, worker.NonRetryable(errors.New("order has no items"))
	}
	order.Total = 0
	for _, item := range order.Items {
		order.Total += item.Price
	}
	return order, nil
}

func chargePayment(ctx context.Context, order Order) (map[string]string, error) {
	if order.Total > 1000 {
		return nil, worker.NonRetryable(errors.New("card declined: amount over limit"))
	}
	log.Printf("charged %.2f to %s", order.Total, order.Email)
	return map[string]string{"payment_id": "pay_123"}, nil // call your payment provider here
}

func reserveStock(ctx context.Context, order Order) (map[string]string, error) {
	log.Printf("reserved %d items", len(order.Items))
	return map[string]string{"reservation_id": "res_456"}, nil // call your stock service here
}

func sendEmail(ctx context.Context, order Order) (map[string]bool, error) {
	log.Printf("sent confirmation email to %s", order.Email)
	return map[string]bool{"sent": true}, nil // call your email service here
}
