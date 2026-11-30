//! 接收端的传输流程（从 `receiver.rs` 拆出，R3 单文件 ≤800 行）。
//!
//! 这里放「一次传输从 offer 到落盘」的全过程：接受/拒绝、准备写入、收分片、
//! 冲突处理、失败检查点、收尾发布。
//!
//! 为什么单独成文件：这些方法的共同点是**都在传一个 `Incoming` 往前走**，
//! 评审时可以顺着一个 `Incoming` 的生命周期读完，不用在配置/构造代码里跳来跳去。

use super::*;

impl FileReceiver {
    /// 发 Accept 并报一次初始进度。返回 false 表示对端已断（未写入任何数据）。
    async fn announce_accept(
        &self,
        incoming: &mut Incoming,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> bool {
        let accept = FileMessage::Accept(er_proto::file::FileAccept {
            transfer_id: incoming.offer.transfer_id,
            start_offset: incoming.expected,
            chunk_size: self.config.chunk_size,
        });
        if channel::send_control(outbound, &accept, self.config.send_timeout)
            .await
            .is_err()
        {
            // 还没写任何数据，直接丢掉工作状态即可。
            self.discard_partial(incoming).await;
            return false;
        }
        sink.emit(TransferEvent::Progress {
            transfer_id: incoming.offer.transfer_id,
            transferred: incoming.expected,
            total: incoming.offer.size,
        })
        .await;
        true
    }

    /// 冲突策略是「跳过」：告诉发送端这个文件已经有了，并记一条 skipped 的完成事件。
    async fn finish_skipped(
        &self,
        offer: &FileOffer,
        existing: PathBuf,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<SessionFlow> {
        let transfer_id = offer.transfer_id;
        let message = FileMessage::Verified {
            transfer_id,
            path: existing.to_string_lossy().into_owned(),
            bytes: 0,
        };
        if channel::send_control(outbound, &message, self.config.send_timeout)
            .await
            .is_err()
        {
            // 对端已经走了；跳过这件事本身已经生效，不必再写事件。
            return Ok(SessionFlow::Stop);
        }
        sink.emit(TransferEvent::Completed {
            transfer_id,
            path: Some(existing),
            bytes: 0,
            sha256: offer.sha256.clone(),
            resumed_from: 0,
            skipped: true,
        })
        .await;
        Ok(SessionFlow::Continue)
    }

    /// 拒绝这次传输，然后继续等下一个 offer。
    ///
    /// 这个组合在 `handle_offer` 里出现了 6 次——每次拒绝的理由不同，
    /// 但「发错误 + 发事件 + 继续会话」的动作完全一样。
    async fn reject_and_continue(
        &self,
        transfer_id: er_core::ids::TransferId,
        err: &EasyRemoteError,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<SessionFlow> {
        self.reject(transfer_id, err, outbound, sink).await;
        Ok(SessionFlow::Continue)
    }

    /// 取一个并发许可；超时或通道关闭都算「忙」，返回 Err 让调用方拒绝。
    async fn acquire_permit(&self) -> Result<OwnedSemaphorePermit> {
        match tokio::time::timeout(
            self.config.queue_timeout,
            Arc::clone(&self.shared.permits).acquire_owned(),
        )
        .await
        {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(_closed)) => Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                "receiver is shut down",
            )),
            Err(_elapsed) => Err(aborted(format!(
                "receiver busy: {:?} queue timeout elapsed",
                self.config.queue_timeout
            ))),
        }
    }

    pub(super) async fn handle_offer(
        &self,
        offer: FileOffer,
        inbound: &mut mpsc::Receiver<Frame>,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<SessionFlow> {
        let transfer_id = offer.transfer_id;
        if let Err(err) = self.validate_offer(&offer) {
            return self
                .reject_and_continue(transfer_id, &err, outbound, sink)
                .await;
        }

        let dest = match path::prepare_destination(
            &self.shared.root,
            &offer.name,
            offer.relative_dir.as_deref(),
        )
        .await
        {
            Ok(dest) => dest,
            Err(err) => {
                return self
                    .reject_and_continue(transfer_id, &err, outbound, sink)
                    .await;
            }
        };

        let plan = match self.plan_conflict(&offer, &dest).await {
            Ok(plan) => plan,
            Err(err) => {
                return self
                    .reject_and_continue(transfer_id, &err, outbound, sink)
                    .await;
            }
        };
        let (reservation, policy) = match plan {
            Plan::Skip(existing) => {
                return self.finish_skipped(&offer, existing, outbound, sink).await;
            }
            Plan::Write(reservation, policy) => (reservation, policy),
        };

        let permit = match self.acquire_permit().await {
            Ok(permit) => permit,
            Err(err) => {
                return self
                    .reject_and_continue(transfer_id, &err, outbound, sink)
                    .await;
            }
        };

        let mut incoming = match self
            .prepare_incoming(offer, policy, reservation, permit)
            .await
        {
            Ok(incoming) => incoming,
            Err(err) => {
                return self
                    .reject_and_continue(transfer_id, &err, outbound, sink)
                    .await;
            }
        };

        if !self.announce_accept(&mut incoming, outbound, sink).await {
            return Ok(SessionFlow::Stop);
        }
        if incoming.expected > 0 {
            tracing::info!(
                offset = incoming.expected,
                "resuming transfer from journalled offset"
            );
        }

        self.receive_chunks(&mut incoming, inbound, outbound, sink)
            .await
    }

    async fn prepare_incoming(
        &self,
        offer: FileOffer,
        policy: ConflictPolicy,
        reservation: Reservation,
        permit: OwnedSemaphorePermit,
    ) -> Result<Incoming> {
        // The reservation already encodes the conflict decision, so it is the
        // single source of truth for the destination name.
        let dest = reservation.path.clone();
        // The sender's resume hint is advisory only: the local journal is the
        // single source of truth for how many bytes are actually on disk.
        tracing::debug!(
            hint = offer.resume_from,
            "sender resume hint (journal wins)"
        );
        let part_name = journal::part_file_name(offer.transfer_id);
        let part = self.shared.tmp_dir.join(&part_name);

        let mut start = 0u64;
        let mut hasher = Sha256::new();
        let mut base_journal: Option<Journal> = None;
        if let Some(existing) = self.shared.journals.load(offer.transfer_id).await? {
            if journal::matches_offer(&existing, &offer.sha256, offer.size, &part_name)
                && existing.offset <= offer.size
            {
                match hash::hash_prefix_with_state(&part, existing.offset).await {
                    Ok(state)
                        if state.bytes == existing.offset
                            && (existing.offset == 0 || state.digest == existing.prefix_digest) =>
                    {
                        start = existing.offset;
                        hasher = state.hasher;
                        base_journal = Some(existing);
                    }
                    Ok(_) => {
                        tracing::warn!("partial file does not match the journal, restarting");
                    }
                    Err(err) => {
                        tracing::warn!("cannot verify partial file: {}", err.message);
                    }
                }
            } else {
                tracing::warn!("journal does not describe the offered file, restarting");
            }
        }

        if start == 0 {
            match tokio::fs::remove_file(&part).await {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(io_error("discard stale partial file", err)),
            }
            let _ = self.shared.journals.remove(offer.transfer_id).await;
        }

        let file = open_part_file(&part, start).await?;
        let mut journal = Journal::new(offer.transfer_id, &offer.sha256, offer.size, &part_name);
        if let Some(existing) = base_journal {
            journal.created_ms = existing.created_ms;
            journal.record(start, existing.prefix_digest);
        }
        Ok(Incoming {
            offer,
            dest,
            part,
            file,
            journal,
            hasher,
            expected: start,
            last_journal: start,
            last_progress: start,
            strikes: 0,
            policy,
            _reservation: Some(reservation),
            _permit: permit,
        })
    }

    async fn receive_chunks(
        &self,
        incoming: &mut Incoming,
        inbound: &mut mpsc::Receiver<Frame>,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<SessionFlow> {
        loop {
            let Some(frame) = self.next_frame(incoming, inbound, sink).await? else {
                return Ok(SessionFlow::Stop);
            };
            match chunk::decode_file_frame(&frame)? {
                FileFrame::Control(message) => {
                    match self
                        .handle_control(incoming, message, outbound, sink)
                        .await?
                    {
                        Some(flow) => return Ok(flow),
                        None => continue,
                    }
                }
                FileFrame::Chunk { header, body } => {
                    match self
                        .absorb_chunk(incoming, header, &body, outbound, sink)
                        .await?
                    {
                        ChunkOutcome::KeepGoing => continue,
                        ChunkOutcome::Done => break,
                        ChunkOutcome::Stop(flow) => return Ok(flow),
                    }
                }
            }
        }

        self.finalize(incoming, outbound, sink).await
    }

    /// 等下一帧；空闲超时算失败并落 checkpoint。返回 `None` 表示要停止整个会话。
    async fn next_frame(
        &self,
        incoming: &mut Incoming,
        inbound: &mut mpsc::Receiver<Frame>,
        sink: &EventSink,
    ) -> Result<Option<Frame>> {
        let transfer_id = incoming.offer.transfer_id;
        match tokio::time::timeout(self.config.idle_timeout, inbound.recv()).await {
            Ok(Some(frame)) => Ok(Some(frame)),
            Ok(None) => {
                self.disconnected(incoming, sink, "peer disconnected mid-transfer")
                    .await?;
                Ok(None)
            }
            Err(_elapsed) => {
                self.checkpoint_for_failure(incoming).await?;
                sink.emit(TransferEvent::Failed {
                    transfer_id,
                    code: ErrorCode::FileTransferTimeout,
                    message: "receiver idle timeout elapsed".into(),
                    retryable: true,
                })
                .await;
                Ok(None)
            }
        }
    }

    /// 处理控制帧。返回 `Some(flow)` 表示要结束本次传输，`None` 表示继续收。
    async fn handle_control(
        &self,
        incoming: &mut Incoming,
        message: FileMessage,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<Option<SessionFlow>> {
        let transfer_id = incoming.offer.transfer_id;
        match message {
            FileMessage::Cancel { reason, .. } => {
                tracing::info!("sender cancelled the transfer: {reason}");
                self.discard_partial(incoming).await;
                sink.emit(TransferEvent::Cancelled {
                    transfer_id,
                    transferred: incoming.expected,
                })
                .await;
                Ok(Some(SessionFlow::Continue))
            }
            FileMessage::Error { code, message, .. } => {
                self.checkpoint_for_failure(incoming).await?;
                sink.emit(TransferEvent::Failed {
                    transfer_id,
                    code: error::code_from_peer(code),
                    message,
                    retryable: error::code_from_peer(code).retryable(),
                })
                .await;
                Ok(Some(SessionFlow::Continue))
            }
            FileMessage::Offer(_) => {
                let message = FileMessage::Error {
                    transfer_id,
                    code: ErrorCode::FileTransferAborted.number(),
                    message: "a transfer is already active on this session".into(),
                };
                let _ = channel::send_control(outbound, &message, self.config.send_timeout).await;
                Ok(None)
            }
            // Progress / Complete / Verified 由发送端发来；接收端是权威，不需要它们。
            _ => Ok(None),
        }
    }

    /// 吸收一片数据：校验顺序与大小、落盘、按间隔写 journal 与发进度。
    async fn absorb_chunk(
        &self,
        incoming: &mut Incoming,
        header: er_proto::file::ChunkHeader,
        body: &[u8],
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<ChunkOutcome> {
        let transfer_id = incoming.offer.transfer_id;
        if header.transfer_id != transfer_id {
            let message = FileMessage::Error {
                transfer_id: header.transfer_id,
                code: ErrorCode::FileChunkOutOfOrder.number(),
                message: "chunk belongs to a different transfer".into(),
            };
            let _ = channel::send_control(outbound, &message, self.config.send_timeout).await;
            return Ok(ChunkOutcome::KeepGoing);
        }
        if header.offset != incoming.expected {
            return self
                .handle_out_of_order(incoming, header.offset, outbound, sink)
                .await;
        }
        if incoming.expected.saturating_add(body.len() as u64) > incoming.offer.size {
            self.checkpoint_for_failure(incoming).await?;
            sink.emit(TransferEvent::Failed {
                transfer_id,
                code: ErrorCode::FileTooLarge,
                message: "peer sent more bytes than the offer declared".into(),
                retryable: false,
            })
            .await;
            return Ok(ChunkOutcome::Stop(SessionFlow::Continue));
        }
        incoming
            .file
            .write_all(body)
            .await
            .map_err(|e| io_error("write partial file", e))?;
        incoming.hasher.update(body);
        incoming.expected += body.len() as u64;

        if incoming.expected.saturating_sub(incoming.last_journal) >= self.config.journal_interval {
            self.persist_progress(incoming).await?;
        }
        if incoming.expected.saturating_sub(incoming.last_progress) >= self.config.progress_interval
        {
            incoming.last_progress = incoming.expected;
            sink.emit(TransferEvent::Progress {
                transfer_id,
                transferred: incoming.expected,
                total: incoming.offer.size,
            })
            .await;
            let message = FileMessage::Progress {
                transfer_id,
                received: incoming.expected,
            };
            let _ = channel::send_control(outbound, &message, self.config.send_timeout).await;
        }
        if header.last || incoming.expected >= incoming.offer.size {
            return Ok(ChunkOutcome::Done);
        }
        Ok(ChunkOutcome::KeepGoing)
    }

    /// 乱序分片：累计 strike，超限判失败；否则请求重传缺口。
    async fn handle_out_of_order(
        &self,
        incoming: &mut Incoming,
        got: u64,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<ChunkOutcome> {
        let transfer_id = incoming.offer.transfer_id;
        incoming.strikes += 1;
        if incoming.strikes > MAX_STRIKES {
            self.checkpoint_for_failure(incoming).await?;
            sink.emit(TransferEvent::Failed {
                transfer_id,
                code: ErrorCode::FileChunkOutOfOrder,
                message: format!("chunk at {got} but expected {}", incoming.expected),
                retryable: true,
            })
            .await;
            return Ok(ChunkOutcome::Stop(SessionFlow::Continue));
        }
        let remaining = incoming.offer.size.saturating_sub(incoming.expected);
        let len = remaining
            .min(self.config.chunk_size as u64)
            .min(MAX_CHUNK_LEN as u64);
        let request = FileMessage::Retransmit {
            transfer_id,
            offset: incoming.expected,
            len: len as u32,
        };
        tracing::warn!(
            got,
            expected = incoming.expected,
            "out-of-order chunk, requesting retransmit"
        );
        if channel::send_control(outbound, &request, self.config.send_timeout)
            .await
            .is_err()
        {
            self.disconnected(incoming, sink, "peer channel closed")
                .await?;
            return Ok(ChunkOutcome::Stop(SessionFlow::Stop));
        }
        Ok(ChunkOutcome::KeepGoing)
    }

    /// Durable state at a failure boundary: keep the partial file for resume, or
    /// drop it when the operator disabled partial retention.
    async fn checkpoint_for_failure(&self, incoming: &mut Incoming) -> Result<()> {
        if self.config.keep_partial_on_error {
            self.persist_progress(incoming).await
        } else {
            self.discard_partial(incoming).await;
            Ok(())
        }
    }

    /// The transport vanished: flush, journal, report, and keep the partial
    /// file so a later offer can resume from it.
    async fn disconnected(
        &self,
        incoming: &mut Incoming,
        sink: &EventSink,
        reason: &str,
    ) -> Result<SessionFlow> {
        self.checkpoint_for_failure(incoming).await?;
        sink.emit(TransferEvent::Failed {
            transfer_id: incoming.offer.transfer_id,
            code: ErrorCode::FileTransferAborted,
            message: reason.to_string(),
            retryable: false,
        })
        .await;
        Ok(SessionFlow::Stop)
    }

    /// Flush the partial file and atomically persist offset + prefix digest.
    async fn persist_progress(&self, incoming: &mut Incoming) -> Result<()> {
        if incoming.expected == 0 {
            return Ok(());
        }
        incoming
            .file
            .flush()
            .await
            .map_err(|e| io_error("flush partial file", e))?;
        incoming
            .file
            .sync_data()
            .await
            .map_err(|e| io_error("sync partial file", e))?;
        let digest = hash::live_digest(&incoming.hasher);
        incoming.journal.record(incoming.expected, digest);
        self.shared.journals.save(&incoming.journal).await?;
        incoming.last_journal = incoming.expected;
        Ok(())
    }

    async fn finalize(
        &self,
        incoming: &mut Incoming,
        outbound: &mpsc::Sender<Frame>,
        sink: &EventSink,
    ) -> Result<SessionFlow> {
        let transfer_id = incoming.offer.transfer_id;
        incoming
            .file
            .flush()
            .await
            .map_err(|e| io_error("flush partial file", e))?;
        incoming
            .file
            .sync_all()
            .await
            .map_err(|e| io_error("sync partial file", e))?;

        // Authoritative check: re-read what is actually on disk, not what we
        // believe we wrote. A corrupted write must never be published.
        let (len, digest) = hash::hash_file(&incoming.part).await?;
        if len != incoming.offer.size || digest != incoming.offer.sha256 {
            let evidence = self.quarantine(incoming).await?;
            let _ = self.shared.journals.remove(transfer_id).await;
            let err = error::hash_mismatch(&incoming.offer.sha256, &digest)
                .with_detail(format!("quarantined at {}", evidence.display()));
            let message = FileMessage::Error {
                transfer_id,
                code: err.code.number(),
                message: err.message.clone(),
            };
            let _ = channel::send_control(outbound, &message, self.config.send_timeout).await;
            sink.emit(TransferEvent::Failed {
                transfer_id,
                code: err.code,
                message: format!("{}; evidence kept at {}", err.message, evidence.display()),
                retryable: false,
            })
            .await;
            tracing::error!(?evidence, "digest mismatch, partial file quarantined");
            return Ok(SessionFlow::Continue);
        }

        let published = self.publish(incoming).await?;
        let _ = self.shared.journals.remove(transfer_id).await;
        let _ = tokio::fs::remove_file(&incoming.part).await;

        let message = FileMessage::Verified {
            transfer_id,
            path: published.to_string_lossy().into_owned(),
            bytes: incoming.offer.size,
        };
        let _ = channel::send_control(outbound, &message, self.config.send_timeout).await;
        sink.emit(TransferEvent::Progress {
            transfer_id,
            transferred: incoming.offer.size,
            total: incoming.offer.size,
        })
        .await;
        sink.emit(TransferEvent::Completed {
            transfer_id,
            path: Some(published),
            bytes: incoming.offer.size,
            sha256: incoming.offer.sha256.clone(),
            resumed_from: incoming.journal.offset.min(incoming.expected),
            skipped: false,
        })
        .await;
        Ok(SessionFlow::Continue)
    }

    /// Move a failed file aside so the evidence survives.
    async fn quarantine(&self, incoming: &mut Incoming) -> Result<PathBuf> {
        tokio::fs::create_dir_all(&self.shared.quarantine_dir)
            .await
            .map_err(|e| io_error("create quarantine directory", e))?;
        let name = incoming
            .dest
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let target = self.shared.quarantine_dir.join(format!(
            "{}-{}-{}",
            incoming.offer.transfer_id.as_id128().encode(),
            crate::time::now_ms(),
            name
        ));
        match tokio::fs::rename(&incoming.part, &target).await {
            Ok(()) => Ok(target),
            Err(err) => Err(io_error("quarantine partial file", err)),
        }
    }

    /// Atomically move the verified partial file into place.
    async fn publish(&self, incoming: &mut Incoming) -> Result<PathBuf> {
        let mut dest = incoming.dest.clone();
        let overwrite = incoming.policy == ConflictPolicy::Overwrite && self.config.allow_overwrite;
        if overwrite {
            path::reject_symlink(&dest).await?;
        } else {
            let mut index = 1u32;
            while tokio::fs::symlink_metadata(&dest).await.is_ok() {
                dest = path::numbered_path(&incoming.dest, index);
                index += 1;
                if index > MAX_RENAME_ATTEMPTS {
                    return Err(EasyRemoteError::new(
                        ErrorCode::FileAlreadyExists,
                        "no free destination name",
                    ));
                }
            }
        }
        tokio::fs::rename(&incoming.part, &dest)
            .await
            .map_err(|e| io_error("publish received file", e))?;
        incoming.dest = dest.clone();
        Ok(dest)
    }

    /// Remove the partial file and journal after an explicit cancel.
    async fn discard_partial(&self, incoming: &mut Incoming) {
        match tokio::fs::remove_file(&incoming.part).await {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => tracing::warn!("could not remove partial file: {err}"),
        }
        if let Err(err) = self
            .shared
            .journals
            .remove(incoming.offer.transfer_id)
            .await
        {
            tracing::warn!("could not remove journal: {}", err.message);
        }
    }

    async fn plan_conflict(&self, offer: &FileOffer, dest: &Path) -> Result<Plan> {
        let exists = tokio::fs::symlink_metadata(dest).await.is_ok();
        if !exists {
            return Ok(Plan::Write(
                self.reserve(dest, false).await?,
                offer.conflict_policy,
            ));
        }
        let mut policy = offer.conflict_policy;
        if policy == ConflictPolicy::Ask {
            policy = self.ask_conflict(offer, dest).await;
        }
        match policy {
            ConflictPolicy::Skip => Ok(Plan::Skip(dest.to_path_buf())),
            ConflictPolicy::Overwrite => {
                if self.config.allow_overwrite {
                    path::reject_symlink(dest).await?;
                    Ok(Plan::Write(self.reserve(dest, true).await?, policy))
                } else {
                    tracing::info!("overwrite downgraded to rename: overwrite is disabled");
                    Ok(Plan::Write(
                        self.reserve(dest, false).await?,
                        ConflictPolicy::Rename,
                    ))
                }
            }
            ConflictPolicy::Rename | ConflictPolicy::Ask => Ok(Plan::Write(
                self.reserve(dest, false).await?,
                ConflictPolicy::Rename,
            )),
        }
    }

    async fn ask_conflict(&self, offer: &FileOffer, dest: &Path) -> ConflictPolicy {
        let Some(resolver) = self.config.ask_resolver.clone() else {
            return self.config.ask_fallback;
        };
        let (reply, answer) = oneshot::channel();
        let query = ConflictQuery {
            offer: offer.clone(),
            existing: dest.to_path_buf(),
            reply,
        };
        if resolver.send(query).await.is_err() {
            return self.config.ask_fallback;
        }
        match tokio::time::timeout(self.config.ask_timeout, answer).await {
            Ok(Ok(policy)) if policy != ConflictPolicy::Ask => policy,
            _ => self.config.ask_fallback,
        }
    }

    /// Reserve a destination name for the duration of the transfer.
    async fn reserve(&self, dest: &Path, overwrite: bool) -> Result<Reservation> {
        let mut index = 0u32;
        loop {
            let candidate = if index == 0 {
                dest.to_path_buf()
            } else {
                path::numbered_path(dest, index)
            };
            let exists = tokio::fs::symlink_metadata(&candidate).await.is_ok();
            let usable = if index == 0 {
                overwrite || !exists
            } else {
                !exists
            };
            if usable {
                let mut set = self
                    .shared
                    .reserved
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if set.insert(candidate.clone()) {
                    drop(set);
                    return Ok(Reservation {
                        shared: Arc::clone(&self.shared),
                        path: candidate,
                    });
                }
            }
            index += 1;
            if index > MAX_RENAME_ATTEMPTS {
                return Err(EasyRemoteError::new(
                    ErrorCode::FileAlreadyExists,
                    "no free destination name",
                ));
            }
        }
    }
}

enum Plan {
    Write(Reservation, ConflictPolicy),
    Skip(PathBuf),
}

async fn open_part_file(part: &Path, start: u64) -> Result<tokio::fs::File> {
    if let Some(parent) = part.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| io_error("create temp directory", e))?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(start == 0)
        .open(part)
        .await
        .map_err(|e| io_error("open partial file", e))?;
    if start > 0 {
        file.set_len(start)
            .await
            .map_err(|e| io_error("truncate partial file", e))?;
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|e| io_error("seek partial file", e))?;
    }
    Ok(file)
}
