package worker

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"time"
)

// Handler runs one task. input is the task's resolved JSON input (templates already
// applied by the engine). The returned value is JSON-encoded and becomes the task output.
//
// Returning an error fails the attempt; the engine retries it according to the
// workflow's retry policy unless the error is wrapped with NonRetryable.
type Handler func(ctx context.Context, input json.RawMessage) (any, error)

// Typed adapts a strongly-typed function into a Handler: the input JSON is decoded
// into In, and Out is encoded as the task output. A decode failure is non-retryable.
func Typed[In any, Out any](fn func(ctx context.Context, in In) (Out, error)) Handler {
	return func(ctx context.Context, raw json.RawMessage) (any, error) {
		var in In
		if len(raw) > 0 && string(raw) != "null" {
			if err := json.Unmarshal(raw, &in); err != nil {
				return nil, NonRetryable(fmt.Errorf("decode input into %T: %w", in, err))
			}
		}
		return fn(ctx, in)
	}
}

// TaskInfo describes the task attempt being executed.
type TaskInfo struct {
	WorkflowID      string
	WorkflowName    string
	WorkflowVersion uint32
	TaskID          string
	Handler         string
	Attempt         uint32 // 1-based
	MaxAttempts     uint32
	Deadline        time.Time
}

// IsLastAttempt reports whether a failure now will fail the task permanently.
func (t TaskInfo) IsLastAttempt() bool { return t.Attempt >= t.MaxAttempts }

// IdempotencyKey is a stable key for this task across retries and engine restarts:
// pass it to external systems (payment APIs, ...) so a repeated attempt is not applied twice.
func (t TaskInfo) IdempotencyKey() string { return t.WorkflowID + "/" + t.TaskID }

type taskInfoKey struct{}

// TaskInfoFrom returns the TaskInfo of the attempt running in ctx.
func TaskInfoFrom(ctx context.Context) TaskInfo {
	ti, _ := ctx.Value(taskInfoKey{}).(TaskInfo)
	return ti
}

type nonRetryableError struct{ err error }

func (e *nonRetryableError) Error() string { return e.err.Error() }
func (e *nonRetryableError) Unwrap() error { return e.err }

// NonRetryable marks an error as permanent: the engine fails the task immediately
// (and with it the workflow) instead of retrying.
func NonRetryable(err error) error {
	if err == nil {
		return nil
	}
	return &nonRetryableError{err: err}
}

// IsNonRetryable reports whether err (or any wrapped error) was marked NonRetryable.
func IsNonRetryable(err error) bool {
	var nr *nonRetryableError
	return errors.As(err, &nr)
}
