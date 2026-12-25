-- Everything the cache does with one key. It is one script so that nothing can come between
-- looking at a key and acting on it.
--
-- KEYS  value  the cached value, as JSON
--       lock   who is computing it, if somebody is
-- ARGV  the action, then what it needs
local value, lock = KEYS[1], KEYS[2]
local action, token = ARGV[1], ARGV[2]

if action == 'get' then
  return redis.call('GET', value)
end

-- `set` and `delete` take the lock away. What is being computed may be older than the change that
-- led to this call, so it must not be kept.

-- set, text, time to live in ms
if action == 'set' then
  redis.call('SET', value, ARGV[2], 'PX', ARGV[3])
  redis.call('DEL', lock)
  return 1
end
if action == 'delete' then
  redis.call('DEL', lock)
  return redis.call('DEL', value)
end

-- discard, the text that was read. Unlike `delete`, it leaves the lock and a newer value alone, or
-- every caller that has read the old value would stop the one that is already replacing it.
if action == 'discard' then
  return redis.call('GET', value) == ARGV[2] and redis.call('DEL', value) or 0
end

-- look, token, lease in ms. Returns the value, or 1 if the caller should compute it, or 0 if
-- somebody else already does.
if action == 'look' then
  local found = redis.call('GET', value)
  if found then
    return found
  end
  return redis.call('SET', lock, token, 'NX', 'PX', ARGV[3]) and 1 or 0
end

-- renew, keep and release are for the one who computes. Returns 0 if that is no longer the caller.
if redis.call('GET', lock) ~= token then
  return 0
end
-- renew, token, lease in ms
if action == 'renew' then
  return redis.call('PEXPIRE', lock, ARGV[3])
end
-- keep, token, text, time to live in ms
if action == 'keep' then
  redis.call('SET', value, ARGV[3], 'PX', ARGV[4])
end
-- keep and release, token
return redis.call('DEL', lock)
