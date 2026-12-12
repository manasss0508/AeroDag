// Package client is the Client SDK: start registered workflows, check their
// status, wait for results and cancel them.
//
//	c, _ := client.New("localhost:7233")
//	run, _ := c.ExecuteWorkflow(ctx, "create_order", 1, order)
//	wf, _ := c.WaitForCompletion(ctx, run.WorkflowID)
package client

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"time"

	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/grpc/status"

	pb "github.com/yourorg/workflow-engine/sdk/protogen/workflowv1"
)

// Status of a workflow instance.
type Status string

const (
	StatusRunning   Status = "RUNNING"
	StatusCompleted Status = "COMPLETED"
	StatusFailed    Status = "FAILED"
	StatusCancelled Status = "CANCELLED"
	StatusUnknown   Status = "UNKNOWN"
)

// TaskStatus of a task inside a workflow instance.
type TaskStatus string

const (
	TaskBlocked   TaskStatus = "BLOCKED"
	TaskReady     TaskStatus = "READY"
	TaskRunning   TaskStatus = "RUNNING"
	TaskCompleted TaskStatus = "COMPLETED"
	TaskFailed    TaskStatus = "FAILED"
	TaskCancelled TaskStatus = "CANCELLED"
)

// ErrNotFound is returned when a workflow (or workflow definition) does not exist.
var ErrNotFound = errors.New("not found")

// ErrNotRunning is returned by CancelWorkflow when the workflow already finished.
var ErrNotRunning = errors.New("workflow is not running")

// EngineError is an error returned by the engine (or the connection to it).
type EngineError struct {
	Code    codes.Code
	Message string
}

func (e *EngineError) Error() string { return fmt.Sprintf("engine: %s: %s", e.Code, e.Message) }

// Is makes errors.Is(err, ErrNotFound) and errors.Is(err, ErrNotRunning) work.
func (e *EngineError) Is(target error) bool {
	switch target {
	case ErrNotFound:
		return e.Code == codes.NotFound
	case ErrNotRunning:
		return e.Code == codes.FailedPrecondition
	}
	return false
}

// IsTemporary reports whether retrying the call later may succeed (engine restarting, network blip).
func IsTemporary(err error) bool {
	var e *EngineError
	return errors.As(err, &e) && (e.Code == codes.Unavailable || e.Code == codes.DeadlineExceeded)
}

// Client talks to the engine's ExecutionService.
type Client struct {
	conn *grpc.ClientConn
	svc  pb.ExecutionServiceClient
}

// New connects to the engine at addr (e.g. "localhost:7233"). Extra dial options
// (TLS credentials, interceptors) replace the default insecure transport.
func New(addr string, opts ...grpc.DialOption) (*Client, error) {
	if len(opts) == 0 {
		opts = []grpc.DialOption{grpc.WithTransportCredentials(insecure.NewCredentials())}
	}
	conn, err := grpc.NewClient(addr, opts...)
	if err != nil {
		return nil, err
	}
	return &Client{conn: conn, svc: pb.NewExecutionServiceClient(conn)}, nil
}

// Close releases the connection.
func (c *Client) Close() error { return c.conn.Close() }

// Run identifies a started workflow.
type Run struct {
	WorkflowID string
	Version    uint32
	// AlreadyExisted is true when an idempotency key matched an earlier run.
	AlreadyExisted bool
}

type executeOptions struct{ idempotencyKey string }

// ExecuteOption customises ExecuteWorkflow.
type ExecuteOption func(*executeOptions)

// WithIdempotencyKey makes ExecuteWorkflow return the existing run when called
// again with the same key (safe client retries, at-most-once start per business id).
func WithIdempotencyKey(key string) ExecuteOption {
	return func(o *executeOptions) { o.idempotencyKey = key }
}

// ExecuteWorkflow starts a registered workflow and returns immediately.
// version 0 means the latest registered version. input is JSON-encoded
// (pass json.RawMessage to send pre-encoded JSON).
func (c *Client) ExecuteWorkflow(ctx context.Context, name string, version uint32, input any, opts ...ExecuteOption) (*Run, error) {
	var o executeOptions
	for _, opt := range opts {
		opt(&o)
	}
	b, err := json.Marshal(input)
	if err != nil {
		return nil, fmt.Errorf("encode input: %w", err)
	}
	resp, err := c.svc.ExecuteWorkflow(ctx, &pb.ExecuteWorkflowRequest{
		WorkflowName:   name,
		Version:        version,
		InputJson:      b,
		IdempotencyKey: o.idempotencyKey,
	})
	if err != nil {
		return nil, wrap(err)
	}
	return &Run{WorkflowID: resp.GetWorkflowId(), Version: resp.GetVersion(), AlreadyExisted: resp.GetAlreadyExisted()}, nil
}

// Workflow is a snapshot of a workflow instance.
type Workflow struct {
	ID          string
	Name        string
	Version     uint32
	Status      Status
	Input       json.RawMessage
	Output      json.RawMessage
	Error       string
	CreatedAt   time.Time
	CompletedAt time.Time // zero while running
	Tasks       []Task    // only when requested
}

// Task is a snapshot of one task of a workflow instance.
type Task struct {
	ID          string
	Handler     string
	Status      TaskStatus
	Attempt     uint32
	MaxAttempts uint32
	Input       json.RawMessage
	Output      json.RawMessage
	Error       string
	WorkerID    string
	StartedAt   time.Time
	CompletedAt time.Time
}

// Done reports whether the workflow reached a final status.
func (w *Workflow) Done() bool { return w.Status != StatusRunning }

// DecodeOutput JSON-decodes the workflow output into v.
func (w *Workflow) DecodeOutput(v any) error {
	if len(w.Output) == 0 {
		return errors.New("workflow has no output")
	}
	return json.Unmarshal(w.Output, v)
}

// Duration from creation to completion (or until now while running).
func (w *Workflow) Duration() time.Duration {
	if w.CompletedAt.IsZero() {
		return time.Since(w.CreatedAt)
	}
	return w.CompletedAt.Sub(w.CreatedAt)
}

// GetWorkflow fetches a workflow; includeTasks adds per-task state.
func (c *Client) GetWorkflow(ctx context.Context, workflowID string, includeTasks bool) (*Workflow, error) {
	resp, err := c.svc.GetWorkflow(ctx, &pb.GetWorkflowRequest{WorkflowId: workflowID, IncludeTasks: includeTasks})
	if err != nil {
		return nil, wrap(err)
	}
	return fromProto(resp.GetWorkflow()), nil
}

type waitOptions struct {
	interval     time.Duration
	includeTasks bool
}

// WaitOption customises WaitForCompletion.
type WaitOption func(*waitOptions)

// WithPollInterval sets how often WaitForCompletion polls (default 200ms).
func WithPollInterval(d time.Duration) WaitOption { return func(o *waitOptions) { o.interval = d } }

// WithTasks includes per-task state in the returned workflow.
func WithTasks() WaitOption { return func(o *waitOptions) { o.includeTasks = true } }

// WaitForCompletion polls until the workflow is COMPLETED, FAILED or CANCELLED,
// or ctx ends. A FAILED/CANCELLED workflow is returned without error: check Status.
// Temporary errors (engine restarting) are retried until ctx ends.
func (c *Client) WaitForCompletion(ctx context.Context, workflowID string, opts ...WaitOption) (*Workflow, error) {
	o := waitOptions{interval: 200 * time.Millisecond}
	for _, opt := range opts {
		opt(&o)
	}
	t := time.NewTicker(o.interval)
	defer t.Stop()
	for {
		wf, err := c.GetWorkflow(ctx, workflowID, o.includeTasks)
		if err != nil && !IsTemporary(err) {
			return nil, err
		}
		if err == nil && wf.Done() {
			return wf, nil
		}
		select {
		case <-ctx.Done():
			if err != nil {
				return nil, err
			}
			return wf, ctx.Err()
		case <-t.C:
		}
	}
}

// ExecuteAndWait starts a workflow and waits for its final state.
func (c *Client) ExecuteAndWait(ctx context.Context, name string, version uint32, input any, opts ...ExecuteOption) (*Workflow, error) {
	run, err := c.ExecuteWorkflow(ctx, name, version, input, opts...)
	if err != nil {
		return nil, err
	}
	return c.WaitForCompletion(ctx, run.WorkflowID)
}

// CancelWorkflow stops a running workflow. Tasks already executing on a worker
// finish, but their results are ignored and no further tasks are dispatched.
// Returns ErrNotRunning (via errors.Is) if the workflow already finished.
func (c *Client) CancelWorkflow(ctx context.Context, workflowID, reason string) error {
	_, err := c.svc.CancelWorkflow(ctx, &pb.CancelWorkflowRequest{WorkflowId: workflowID, Reason: reason})
	return wrap(err)
}

// ListOptions filters ListWorkflows.
type ListOptions struct {
	Name   string
	Status Status // "" = any
	Limit  uint32 // default 50, max 500
}

// ListWorkflows returns recent workflows, newest first.
func (c *Client) ListWorkflows(ctx context.Context, opt ListOptions) ([]*Workflow, error) {
	resp, err := c.svc.ListWorkflows(ctx, &pb.ListWorkflowsRequest{
		WorkflowName: opt.Name,
		Status:       statusToProto(opt.Status),
		Limit:        opt.Limit,
	})
	if err != nil {
		return nil, wrap(err)
	}
	out := make([]*Workflow, 0, len(resp.GetWorkflows()))
	for _, w := range resp.GetWorkflows() {
		out = append(out, fromProto(w))
	}
	return out, nil
}

func wrap(err error) error {
	if err == nil {
		return nil
	}
	if s, ok := status.FromError(err); ok {
		return &EngineError{Code: s.Code(), Message: s.Message()}
	}
	return err
}

func ms(v int64) time.Time {
	if v == 0 {
		return time.Time{}
	}
	return time.UnixMilli(v)
}

func fromProto(w *pb.WorkflowInfo) *Workflow {
	out := &Workflow{
		ID:          w.GetWorkflowId(),
		Name:        w.GetWorkflowName(),
		Version:     w.GetVersion(),
		Status:      statusFromProto(w.GetStatus()),
		Input:       w.GetInputJson(),
		Output:      w.GetOutputJson(),
		Error:       w.GetError(),
		CreatedAt:   ms(w.GetCreatedAtUnixMs()),
		CompletedAt: ms(w.GetCompletedAtUnixMs()),
	}
	for _, t := range w.GetTasks() {
		out.Tasks = append(out.Tasks, Task{
			ID:          t.GetTaskId(),
			Handler:     t.GetHandler(),
			Status:      taskStatusFromProto(t.GetStatus()),
			Attempt:     t.GetAttempt(),
			MaxAttempts: t.GetMaxAttempts(),
			Input:       t.GetInputJson(),
			Output:      t.GetOutputJson(),
			Error:       t.GetError(),
			WorkerID:    t.GetWorkerId(),
			StartedAt:   ms(t.GetStartedAtUnixMs()),
			CompletedAt: ms(t.GetCompletedAtUnixMs()),
		})
	}
	return out
}

func statusFromProto(s pb.WorkflowStatus) Status {
	switch s {
	case pb.WorkflowStatus_WORKFLOW_STATUS_RUNNING:
		return StatusRunning
	case pb.WorkflowStatus_WORKFLOW_STATUS_COMPLETED:
		return StatusCompleted
	case pb.WorkflowStatus_WORKFLOW_STATUS_FAILED:
		return StatusFailed
	case pb.WorkflowStatus_WORKFLOW_STATUS_CANCELLED:
		return StatusCancelled
	}
	return StatusUnknown
}

func statusToProto(s Status) pb.WorkflowStatus {
	switch s {
	case StatusRunning:
		return pb.WorkflowStatus_WORKFLOW_STATUS_RUNNING
	case StatusCompleted:
		return pb.WorkflowStatus_WORKFLOW_STATUS_COMPLETED
	case StatusFailed:
		return pb.WorkflowStatus_WORKFLOW_STATUS_FAILED
	case StatusCancelled:
		return pb.WorkflowStatus_WORKFLOW_STATUS_CANCELLED
	}
	return pb.WorkflowStatus_WORKFLOW_STATUS_UNSPECIFIED
}

func taskStatusFromProto(s pb.TaskStatus) TaskStatus {
	switch s {
	case pb.TaskStatus_TASK_STATUS_BLOCKED:
		return TaskBlocked
	case pb.TaskStatus_TASK_STATUS_READY:
		return TaskReady
	case pb.TaskStatus_TASK_STATUS_RUNNING:
		return TaskRunning
	case pb.TaskStatus_TASK_STATUS_COMPLETED:
		return TaskCompleted
	case pb.TaskStatus_TASK_STATUS_FAILED:
		return TaskFailed
	case pb.TaskStatus_TASK_STATUS_CANCELLED:
		return TaskCancelled
	}
	return TaskStatus("UNKNOWN")
}
