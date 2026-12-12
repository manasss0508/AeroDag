package worker

import (
	"context"
	"encoding/json"
	"fmt"
	"runtime/debug"
	"time"

	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/status"

	pb "github.com/yourorg/workflow-engine/sdk/protogen/workflowv1"
)

// taskServer implements WorkerService: the engine calls ExecuteTask for every attempt.
type taskServer struct {
	pb.UnimplementedWorkerServiceServer
	w     *Worker
	slots chan struct{}
}

func (s *taskServer) ExecuteTask(ctx context.Context, req *pb.ExecuteTaskRequest) (*pb.ExecuteTaskResponse, error) {
	h := s.w.handler(req.GetHandler())
	if h == nil {
		return nil, status.Errorf(codes.NotFound, "handler %q is not registered on worker %s", req.GetHandler(), s.w.cfg.WorkerID)
	}

	// Bound concurrency.
	select {
	case s.slots <- struct{}{}:
		defer func() { <-s.slots }()
	case <-ctx.Done():
		return nil, status.FromContextError(ctx.Err()).Err()
	}

	info := TaskInfo{
		WorkflowID:      req.GetWorkflowId(),
		WorkflowName:    req.GetWorkflowName(),
		WorkflowVersion: req.GetWorkflowVersion(),
		TaskID:          req.GetTaskId(),
		Handler:         req.GetHandler(),
		Attempt:         req.GetAttempt(),
		MaxAttempts:     req.GetMaxAttempts(),
	}
	if ms := req.GetDeadlineUnixMs(); ms > 0 {
		info.Deadline = time.UnixMilli(ms)
		var cancel context.CancelFunc
		ctx, cancel = context.WithDeadline(ctx, info.Deadline)
		defer cancel()
	}
	ctx = context.WithValue(ctx, taskInfoKey{}, info)

	log := s.w.log.With("workflow_id", info.WorkflowID, "task", info.TaskID, "attempt", info.Attempt)
	start := time.Now()
	out, err := safeCall(ctx, h, json.RawMessage(req.GetInputJson()))
	if err != nil {
		log.Warn("task failed", "err", err, "retryable", !IsNonRetryable(err), "duration", time.Since(start))
		return &pb.ExecuteTaskResponse{
			Success:      false,
			ErrorMessage: err.Error(),
			Retryable:    !IsNonRetryable(err),
		}, nil
	}

	b, err := json.Marshal(out)
	if err != nil {
		return &pb.ExecuteTaskResponse{
			Success:      false,
			ErrorMessage: fmt.Sprintf("encode output: %v", err),
			Retryable:    false,
		}, nil
	}
	log.Info("task completed", "duration", time.Since(start))
	return &pb.ExecuteTaskResponse{Success: true, OutputJson: b}, nil
}

// safeCall turns a panic in user code into a non-retryable error.
func safeCall(ctx context.Context, h Handler, in json.RawMessage) (out any, err error) {
	defer func() {
		if r := recover(); r != nil {
			err = NonRetryable(fmt.Errorf("handler panicked: %v\n%s", r, debug.Stack()))
		}
	}()
	return h(ctx, in)
}
