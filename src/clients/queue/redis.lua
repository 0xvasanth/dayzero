-- Everything that changes the queue of one job. It is one script so that no step is ever seen half
-- done, and so that every time comes from the clock of Redis.
--
-- KEYS  due     sorted set, id -> when the job may be handed out, in milliseconds. That is the
--               end of its lease or of its pause, if it has one.
--       tries   hash, id -> how often it was handed out
--       jobs    hash, id -> the stored job
--       failed  list, ids of the jobs that failed for good
-- ARGV  the action, then what it needs
--
-- A Redis that is full refuses a script when its first write could need memory, and lets it finish
-- otherwise. So all actions but `send` begin with a write that frees some. Or the jobs that have
-- filled Redis could not be taken any more, and it would stay full.
local due, tries, jobs, failed = KEYS[1], KEYS[2], KEYS[3], KEYS[4]
local action, id = ARGV[1], ARGV[2]
local time = redis.call('TIME')
local now = time[1] * 1000 + math.floor(time[2] / 1000)

-- send, id, text
if action == 'send' then
  redis.call('HSET', jobs, id, ARGV[3])
  redis.call('ZADD', due, now, id)
  return 1
end

-- receive, how many at most, lease in ms. Returns the id, tries and text of each job.
if action == 'receive' then
  local leased = {}
  for _, id in ipairs(redis.call('ZRANGEBYSCORE', due, '-inf', now, 'LIMIT', 0, ARGV[2])) do
    local text = redis.call('HGET', jobs, id)
    if text then
      redis.call('ZREM', due, id)
      redis.call('ZADD', due, now + ARGV[3], id)
      leased[#leased + 1] = {id, redis.call('HINCRBY', tries, id, 1), text}
    else
      redis.call('ZREM', due, id)
    end
  end
  return leased
end

-- retry_failed, how many at most. Returns how many there were.
if action == 'retry_failed' then
  local ids = redis.call('LRANGE', failed, 0, ARGV[2] - 1)
  for _, id in ipairs(ids) do
    local text = redis.call('HGET', jobs, id)
    if text then
      -- Under a new id, so that a receipt from before means nothing.
      redis.call('HDEL', jobs, id)
      redis.call('HSET', jobs, id .. '+', text)
      redis.call('ZADD', due, now, id .. '+')
    end
  end
  redis.call('LTRIM', failed, #ids, -1)
  return #ids
end

-- extend, finish and fail, each with an id, the tries of the receipt and a lease in ms.
-- Returns 0 if the lease has ended.
local lease_end = redis.call('ZSCORE', due, id)
if not lease_end or tonumber(lease_end) <= now or redis.call('HGET', tries, id) ~= ARGV[3] then
  return 0
end
if action == 'extend' then
  redis.call('ZREM', due, id)
  redis.call('ZADD', due, now + ARGV[4], id)
  return 1
end
redis.call('ZREM', due, id)
redis.call('HDEL', tries, id)
if action == 'finish' then
  redis.call('HDEL', jobs, id)
else
  redis.call('RPUSH', failed, id)
end
return 1
