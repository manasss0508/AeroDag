// Benchmark: starts many workflows at once and measures how fast the engine finishes them.
//
// Needs the engine and the example worker running (examples/order-demo).
//
//	go run . -n 2000 -c 100
package main

import (
	"context"
	"flag"
	"fmt"
	"sort"
	"sync"
	"time"

	"github.com/yourorg/workflow-engine/sdk/client-sdk"
)

func main() {
	total := flag.Int("n", 1000, "how many workflows to run")
	parallel := flag.Int("c", 50, "how many to run at the same time")
	engineAddr := flag.String("engine", "localhost:7233", "engine address")
	flag.Parse()

	engine, err := client.New(*engineAddr)
	if err != nil {
		panic(err)
	}

	order := map[string]any{
		"email": "bench@example.com",
		"items": []map[string]any{{"name": "book", "price": 12.5}},
	}

	var (
		mu        sync.Mutex
		durations []time.Duration
		failed    int
		wg        sync.WaitGroup
		jobs      = make(chan struct{}, *total)
	)
	for i := 0; i < *total; i++ {
		jobs <- struct{}{}
	}
	close(jobs)

	start := time.Now()
	for i := 0; i < *parallel; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for range jobs {
				ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
				workflow, err := engine.ExecuteAndWait(ctx, "create_order", 1, order)
				cancel()

				mu.Lock()
				if err != nil || workflow.Status != client.StatusCompleted {
					failed++
				} else {
					durations = append(durations, workflow.Duration())
				}
				mu.Unlock()
			}
		}()
	}
	wg.Wait()
	elapsed := time.Since(start)

	done := len(durations)
	fmt.Printf("completed %d, failed %d, in %s\n", done, failed, elapsed.Round(time.Millisecond))
	fmt.Printf("throughput: %.0f workflows/s (%.0f tasks/s)\n", float64(done)/elapsed.Seconds(), float64(done*4)/elapsed.Seconds())
	if done > 0 {
		sort.Slice(durations, func(i, j int) bool { return durations[i] < durations[j] })
		pick := func(p float64) time.Duration { return durations[int(p*float64(done-1))].Round(time.Millisecond) }
		fmt.Printf("workflow latency: p50 %s, p95 %s, p99 %s\n", pick(0.50), pick(0.95), pick(0.99))
	}
}
