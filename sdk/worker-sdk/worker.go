// Package worker is the Worker SDK: it hosts your business-logic handlers,
// registers them and your workflow definitions with the engine, and executes
// the tasks the engine dispatches.
//
//	w := worker.New(worker.Config{EngineAddr: "localhost:7233", ListenAddr: ":50051"})
//	w.Register("charge_payment", worker.Typed(ChargePayment))
//	w.RegisterWorkflowFile("./workflows/create_order.yaml")
//	if err := w.Run(ctx); err != nil { log.Fatal(err) }
package worker

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"os"
	"sort"
	"strings"
	"sync"
	"time"

	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/grpc/status"

	pb "github.com/yourorg/workflow-engine/sdk/protogen/workflowv1"
)

// Config configures a Worker. Zero values get sensible defaults.
type Config struct {
	// EngineAddr is the engine's gRPC address. Default "localhost:7233".
	EngineAddr string
	// ListenAddr is where this worker's gRPC server listens. Default ":50051".
	ListenAddr string
	// AdvertiseAddr is the host:port the ENGINE dials to reach this worker.
	// Default: "localhost:<port of ListenAddr>". Set it when the engine runs on
	// another machine or container (e.g. "order-worker:50051").
	AdvertiseAddr string
	// WorkerID identifies the worker. Default "<hostname>-<listen port>".
	WorkerID string
	// MaxConcurrentTasks caps tasks executed in parallel. Default 100.
	MaxConcurrentTasks int
	// ShutdownTimeout bounds how long Run waits for running tasks on shutdown. Default 30s.
	ShutdownTimeout time.Duration
	// Logger defaults to slog.Default().
	Logger *slog.Logger
	// DialOptions are extra gRPC options for the engine connection (TLS, interceptors).
	DialOptions []grpc.DialOption
	// ServerOptions are extra gRPC options for the worker server.
	ServerOptions []grpc.ServerOption
}

// Worker hosts handlers and talks to the engine.
type Worker struct {
	cfg       Config
	log       *slog.Logger
	mu        sync.RWMutex
	handlers  map[string]Handler
	workflows []workflowSource
	regErr    error

	engine            pb.RegistrationServiceClient
	heartbeatInterval time.Duration
}

type workflowSource struct {
	origin string
	yaml   string
}

// New creates a Worker.
func New(cfg Config) *Worker {
	if cfg.EngineAddr == "" {
		cfg.EngineAddr = "localhost:7233"
	}
	if cfg.ListenAddr == "" {
		cfg.ListenAddr = ":50051"
	}
	if cfg.MaxConcurrentTasks <= 0 {
		cfg.MaxConcurrentTasks = 100
	}
	if cfg.ShutdownTimeout <= 0 {
		cfg.ShutdownTimeout = 30 * time.Second
	}
	if cfg.Logger == nil {
		cfg.Logger = slog.Default()
	}
	_, port, _ := net.SplitHostPort(cfg.ListenAddr)
	if cfg.AdvertiseAddr == "" {
		cfg.AdvertiseAddr = "localhost:" + port
	}
	if cfg.WorkerID == "" {
		host, _ := os.Hostname()
		if host == "" {
			host = "worker"
		}
		cfg.WorkerID = fmt.Sprintf("%s-%s", host, port)
	}
	return &Worker{
		cfg:      cfg,
		log:      cfg.Logger.With("worker_id", cfg.WorkerID),
		handlers: map[string]Handler{},
	}
}

// Register adds a handler. Names must match the `handler:` fields in your workflow YAML.
func (w *Worker) Register(name string, h Handler) {
	w.mu.Lock()
	defer w.mu.Unlock()
	switch {
	case strings.TrimSpace(name) == "":
		w.regErr = errors.Join(w.regErr, errors.New("handler name is empty"))
	case h == nil:
		w.regErr = errors.Join(w.regErr, fmt.Errorf("handler %q is nil", name))
	case w.handlers[name] != nil:
		w.regErr = errors.Join(w.regErr, fmt.Errorf("handler %q registered twice", name))
	default:
		w.handlers[name] = h
	}
}

// RegisterWorkflowFile queues a workflow YAML file; it is submitted to the engine
// (and validated against this worker's handlers) when Run starts.
func (w *Worker) RegisterWorkflowFile(path string) {
	b, err := os.ReadFile(path)
	w.mu.Lock()
	defer w.mu.Unlock()
	if err != nil {
		w.regErr = errors.Join(w.regErr, fmt.Errorf("read workflow %s: %w", path, err))
		return
	}
	w.workflows = append(w.workflows, workflowSource{origin: path, yaml: string(b)})
}

// RegisterWorkflowYAML queues an in-memory workflow definition.
func (w *Worker) RegisterWorkflowYAML(yaml string) {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.workflows = append(w.workflows, workflowSource{origin: "inline", yaml: yaml})
}

// ID returns the worker id.
func (w *Worker) ID() string { return w.cfg.WorkerID }

func (w *Worker) handlerNames() []string {
	w.mu.RLock()
	defer w.mu.RUnlock()
	names := make([]string, 0, len(w.handlers))
	for n := range w.handlers {
		names = append(names, n)
	}
	sort.Strings(names)
	return names
}

func (w *Worker) handler(name string) Handler {
	w.mu.RLock()
	defer w.mu.RUnlock()
	return w.handlers[name]
}

// Run starts the worker's gRPC server, registers the worker and its workflows with
// the engine, heartbeats, and blocks until ctx is cancelled (then shuts down gracefully:
// deregisters, and waits for running tasks up to ShutdownTimeout).
//
// It returns an error if a workflow definition is rejected by the engine.
func (w *Worker) Run(ctx context.Context) error {
	w.mu.RLock()
	regErr, nHandlers := w.regErr, len(w.handlers)
	w.mu.RUnlock()
	if regErr != nil {
		return regErr
	}
	if nHandlers == 0 {
		return errors.New("no handlers registered")
	}

	lis, err := net.Listen("tcp", w.cfg.ListenAddr)
	if err != nil {
		return fmt.Errorf("listen %s: %w", w.cfg.ListenAddr, err)
	}
	srv := grpc.NewServer(w.cfg.ServerOptions...)
	pb.RegisterWorkerServiceServer(srv, &taskServer{w: w, slots: make(chan struct{}, w.cfg.MaxConcurrentTasks)})
	serveErr := make(chan error, 1)
	go func() { serveErr <- srv.Serve(lis) }()
	w.log.Info("worker listening", "listen", w.cfg.ListenAddr, "advertise", w.cfg.AdvertiseAddr)

	opts := append([]grpc.DialOption{grpc.WithTransportCredentials(insecure.NewCredentials())}, w.cfg.DialOptions...)
	conn, err := grpc.NewClient(w.cfg.EngineAddr, opts...)
	if err != nil {
		srv.Stop()
		return fmt.Errorf("engine client: %w", err)
	}
	defer conn.Close()
	w.engine = pb.NewRegistrationServiceClient(conn)

	if err := w.registerAll(ctx, true); err != nil {
		// Don't leave a registered worker behind that will never serve tasks.
		w.deregister()
		srv.Stop()
		return err
	}

	hbDone := make(chan struct{})
	go func() { defer close(hbDone); w.heartbeatLoop(ctx) }()

	select {
	case <-ctx.Done():
	case err := <-serveErr:
		return fmt.Errorf("worker server stopped: %w", err)
	}

	w.log.Info("shutting down worker")
	<-hbDone
	w.deregister()

	stopped := make(chan struct{})
	go func() { srv.GracefulStop(); close(stopped) }()
	select {
	case <-stopped:
	case <-time.After(w.cfg.ShutdownTimeout):
		w.log.Warn("shutdown timeout: aborting running tasks")
		srv.Stop()
	}
	return nil
}

func (w *Worker) deregister() {
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	if _, err := w.engine.DeregisterWorker(ctx, &pb.DeregisterWorkerRequest{WorkerId: w.cfg.WorkerID}); err != nil {
		w.log.Warn("deregister failed", "err", err)
	}
}

// registerAll registers the worker then its workflows. When waitForEngine is true it
// retries until the engine is reachable (or ctx ends).
func (w *Worker) registerAll(ctx context.Context, waitForEngine bool) error {
	backoff := 500 * time.Millisecond
	for {
		resp, err := w.engine.RegisterWorker(ctx, &pb.RegisterWorkerRequest{
			WorkerId: w.cfg.WorkerID,
			Address:  w.cfg.AdvertiseAddr,
			Handlers: w.handlerNames(),
		})
		if err == nil {
			w.heartbeatInterval = time.Duration(resp.GetHeartbeatIntervalSeconds()) * time.Second
			if w.heartbeatInterval <= 0 {
				w.heartbeatInterval = 5 * time.Second
			}
			w.log.Info("registered with engine", "engine", w.cfg.EngineAddr, "handlers", w.handlerNames())
			break
		}
		if !waitForEngine || status.Code(err) != codes.Unavailable {
			return fmt.Errorf("register worker: %w", err)
		}
		w.log.Warn("engine not reachable, retrying", "engine", w.cfg.EngineAddr, "in", backoff)
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(backoff):
		}
		backoff = min(backoff*2, 10*time.Second)
	}

	w.mu.RLock()
	workflows := append([]workflowSource(nil), w.workflows...)
	w.mu.RUnlock()
	for _, wf := range workflows {
		resp, err := w.engine.RegisterWorkflow(ctx, &pb.RegisterWorkflowRequest{
			WorkerId:     w.cfg.WorkerID,
			WorkflowYaml: wf.yaml,
		})
		if err != nil {
			return fmt.Errorf("register workflow %s: %s", wf.origin, status.Convert(err).Message())
		}
		w.log.Info("workflow registered", "workflow", resp.GetWorkflowName(), "version", resp.GetVersion(),
			"tasks", resp.GetTaskCount(), "new", resp.GetCreated())
	}
	return nil
}

func (w *Worker) heartbeatLoop(ctx context.Context) {
	t := time.NewTicker(w.heartbeatInterval)
	defer t.Stop()
	failing := false
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.C:
		}
		hctx, cancel := context.WithTimeout(ctx, w.heartbeatInterval)
		resp, err := w.engine.Heartbeat(hctx, &pb.HeartbeatRequest{WorkerId: w.cfg.WorkerID})
		cancel()
		switch {
		case err != nil:
			if !failing {
				w.log.Warn("heartbeat failed", "err", err)
			}
			failing = true
		case !resp.GetKnown():
			w.log.Warn("engine does not know this worker, re-registering")
			if err := w.registerAll(ctx, false); err != nil {
				w.log.Error("re-registration failed", "err", err)
			}
			failing = false
		default:
			if failing {
				w.log.Info("heartbeat restored")
			}
			failing = false
		}
	}
}
