package worker

import (
	"context"
	"encoding/json"
	"errors"
	"testing"
	"time"

	pb "github.com/yourorg/workflow-engine/sdk/protogen/workflowv1"
)

type in struct {
	N int `json:"n"`
}
type out struct {
	Double int    `json:"double"`
	Task   string `json:"task"`
}

func newTestServer() *taskServer {
	w := New(Config{ListenAddr: ":0"})
	w.Register("double", Typed(func(ctx context.Context, i in) (out, error) {
		if i.N < 0 {
			return out{}, NonRetryable(errors.New("negative"))
		}
		if i.N == 13 {
			return out{}, errors.New("unlucky, try again")
		}
		return out{Double: i.N * 2, Task: TaskInfoFrom(ctx).TaskID}, nil
	}))
	w.Register("panics", func(ctx context.Context, _ json.RawMessage) (any, error) { panic("boom") })
	return &taskServer{w: w, slots: make(chan struct{}, 2)}
}

func call(t *testing.T, s *taskServer, handler, input string) *pb.ExecuteTaskResponse {
	t.Helper()
	resp, err := s.ExecuteTask(context.Background(), &pb.ExecuteTaskRequest{
		WorkflowId: "wf", TaskId: "t1", Handler: handler, Attempt: 1, MaxAttempts: 3,
		InputJson: []byte(input), DeadlineUnixMs: time.Now().Add(time.Second).UnixMilli(),
	})
	if err != nil {
		t.Fatalf("ExecuteTask: %v", err)
	}
	return resp
}

func TestExecuteTask(t *testing.T) {
	s := newTestServer()

	r := call(t, s, "double", `{"n":21}`)
	if !r.Success || string(r.OutputJson) != `{"double":42,"task":"t1"}` {
		t.Fatalf("success case: %+v", r)
	}
	r = call(t, s, "double", `{"n":13}`)
	if r.Success || !r.Retryable {
		t.Fatalf("retryable case: %+v", r)
	}
	r = call(t, s, "double", `{"n":-1}`)
	if r.Success || r.Retryable {
		t.Fatalf("non-retryable case: %+v", r)
	}
	r = call(t, s, "double", `{"n":"oops"}`)
	if r.Success || r.Retryable {
		t.Fatalf("bad input should be non-retryable: %+v", r)
	}
	r = call(t, s, "panics", `{}`)
	if r.Success || r.Retryable {
		t.Fatalf("panic should be non-retryable: %+v", r)
	}
	if _, err := s.ExecuteTask(context.Background(), &pb.ExecuteTaskRequest{Handler: "missing"}); err == nil {
		t.Fatal("unknown handler should error")
	}
}

func TestRegisterErrors(t *testing.T) {
	w := New(Config{})
	w.Register("a", func(context.Context, json.RawMessage) (any, error) { return nil, nil })
	w.Register("a", func(context.Context, json.RawMessage) (any, error) { return nil, nil })
	w.RegisterWorkflowFile("/does/not/exist.yaml")
	err := w.Run(context.Background())
	if err == nil {
		t.Fatal("expected registration errors")
	}
}
